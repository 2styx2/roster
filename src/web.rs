//! `roster web HOST [SERVICE] METHOD PATH`: curl calls a service's API with
//! its stored Login. curl's argv holds nothing secret: the Login, the body
//! and the headers go to it as a config on stdin (`-K -`).

use crate::inventory::{Inventory, LOGINS, Service};
use crate::vault::{self, Secret};
use crate::{Fail, errors, usage_error};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::Stdio;
use zeroize::Zeroizing;

/// The line curl's `-w` writes to stderr, which roster takes back.
const MARK: &str = "roster-http-status:";

/// What follows `web`: HOST [SERVICE] METHOD PATH, `-d BODY`, `-H HEADER`,
/// `-k` and `--stdin` (the body and headers as JSON on stdin).
#[derive(Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Args {
    #[serde(skip)]
    pub words: Vec<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub headers: Vec<String>,
    #[serde(skip)]
    pub insecure: bool,
    #[serde(skip)]
    pub stdin: bool,
}

pub(crate) fn failed(msg: String) -> Fail {
    Fail { code: 1, msg }
}

/// A `KEY = "VALUE"` line of a curl config, written straight into `config`
/// so no copy of the value is left unwiped.
pub(crate) fn option(config: &mut String, key: &str, parts: &[&str]) {
    config.push_str(key);
    config.push_str(" = \"");
    for c in parts.iter().flat_map(|p| p.chars()) {
        match c {
            '\\' | '"' => config.extend(['\\', c]),
            '\n' => config.push_str("\\n"),
            '\r' => config.push_str("\\r"),
            '\t' => config.push_str("\\t"),
            _ => config.push(c),
        }
    }
    config.push_str("\"\n");
}

/// `scheme://host[:port]` of a service URL; any user info is dropped.
fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    Some(format!("{scheme}://{authority}"))
}

pub fn run(inv: &Inventory, mut args: Args) -> Result<(), Fail> {
    if args.stdin {
        // `{"body": B, "headers": [H, ...]}`: a body read this way is text,
        // never `@FILE`.
        let mut text = String::new();
        let _ = std::io::stdin().read_to_string(&mut text);
        let more: Args =
            serde_json::from_str(&text).map_err(|e| usage_error(format!("--stdin: {e}")))?;
        args.headers.extend(more.headers);
        args.body = more.body.or(args.body);
    }
    let (name, service, method, path) = match &args.words[..] {
        [h, s, m, p] => (h, Some(s), m, p),
        [h, m, p] => (h, None, m, p),
        _ => return Err(usage_error("web needs HOST [SERVICE] METHOD PATH")),
    };
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(usage_error(format!(
            "METHOD '{method}' isn't like GET or POST"
        )));
    }
    let leaves = path.starts_with("//") || path.contains("://") || path.contains("..");
    if !path.starts_with('/')
        || leaves
        || path.contains(|c: char| c.is_whitespace() || c.is_control() || c == '\\')
    {
        let msg = "PATH must start with / and stay on the service's origin";
        return Err(usage_error(format!("{msg}: no //, ://, .., spaces or \\")));
    }
    if args.body.as_deref() == Some("@-") && !args.stdin {
        return Err(usage_error(
            "-d @- can't be used: curl's stdin carries the Login",
        ));
    }
    let host = inv.hosts.iter().find(|h| &h.name == name);
    let host = host.ok_or_else(|| {
        let msg = format!("no Host named '{name}' in the Inventory");
        failed(errors::hint(msg, "`roster ls` lists the Hosts"))
    })?;
    // Without SERVICE: the one `ls` shows as the Host's web UI.
    let svc = host.services.iter().find(|s| match service {
        Some(n) => &s.name == n,
        None => s.url.is_some() && s.url == host.web,
    });
    let svc = svc.ok_or_else(|| match service {
        Some(n) => failed(format!("{name} has no service '{n}'")),
        None => failed(format!("{name} has no web service: name one")),
    })?;
    let what = format!("{name} {}", svc.name);
    if !LOGINS.contains(&svc.login.as_str()) {
        let msg = format!("{what}: login: {} isn't a login roster knows", svc.login);
        let hint = format!(
            "use one of {}, or map the name to one in web_login_names",
            LOGINS.join(", ")
        );
        return Err(failed(errors::hint(msg, &hint)));
    }
    let base = svc.url.as_deref().and_then(origin);
    let base = base.ok_or_else(|| failed(format!("{what} has no http(s) URL")))?;
    let mut config = Zeroizing::new(String::new());
    // A kept UniFi session, and where it is kept; a vSphere session.
    let mut unifi = None;
    let mut vsphere = None;
    let secret = match &svc.auth {
        Some(auth) if svc.login != "none" => vault::resolve(auth, &what)?,
        _ => None,
    };
    let insecure = args.insecure || !svc.verify;
    let user = svc.user.as_deref().unwrap_or_default();
    let call = Call {
        what: &what,
        base: &base,
        insecure,
    };
    if let Some(secret) = &secret {
        match svc.login.as_str() {
            "unifi" => {
                let path = crate::unifi::path(name, &svc.name);
                let kept = crate::unifi::load(&path, &base, user);
                let cached = kept.is_some();
                let session = match kept {
                    Some(s) => s,
                    None => crate::unifi::login(&call, &path, user, secret)?,
                };
                config.push_str(&session.config());
                unifi = Some((path, cached));
            }
            "vsphere" => {
                let session = crate::vsphere::login(&call, user, secret)?;
                config.push_str(&session.config());
                vsphere = Some(session);
            }
            "token" | "openvpnas" => {
                let token = login(svc, &call, user, secret)?;
                send_token(&mut config, &svc.token.token_header, &token);
            }
            "bearer" => send_token(&mut config, &svc.token.token_header, secret.expose()),
            _ => option(&mut config, "user", &[user, ":", secret.expose()]),
        }
    }
    // The caller's headers go in the config too: argv is for all to see.
    let mut extra = Vec::new();
    for header in &args.headers {
        option(&mut config, "header", &[header]);
    }
    // A vSphere call under /sdk: its SOAPAction, and XML unless told.
    let soap = vsphere.as_ref().filter(|_| path.starts_with("/sdk"));
    let action = soap.map(|s| format!("SOAPAction: {}", s.action));
    let given = |name: &str| {
        let prefix = format!("{}:", name.to_ascii_lowercase());
        args.headers
            .iter()
            .any(|h| h.to_ascii_lowercase().starts_with(&prefix))
    };
    if let Some(action) = action.as_deref().filter(|_| !given("soapaction")) {
        extra.extend(["-H", action]);
    }
    if soap.is_some() && args.body.is_some() && !given("content-type") {
        extra.extend(["-H", crate::vsphere::CONTENT_TYPE]);
    }
    let mut data = Zeroizing::new(String::new());
    match args.body.as_deref() {
        Some(file) if file.starts_with('@') && !args.stdin => extra.extend(["--data-binary", file]),
        Some(body) if soap.is_some() => {
            option(&mut data, "data-raw", &[&crate::vsphere::envelope(body)]);
        }
        Some(body) => option(&mut data, "data-raw", &[body]),
        None => {}
    }
    config.push_str(&data);
    let url = format!("{base}{path}");
    let status = match (&unifi, &secret) {
        // A kept session the console may have ended: the reply is held back,
        // and a 401 logs in again and calls once more.
        (Some((kept, true)), Some(secret)) => {
            let (status, out) = call.curl(&extra, method, &url, &config, Some(secret))?;
            if status == 401 {
                crate::unifi::drop_file(kept);
                let session = crate::unifi::login(&call, kept, user, secret)?;
                let mut config = session.config();
                config.push_str(&data);
                call.curl(&extra, method, &url, &config, None)?.0
            } else {
                let mut stdout = std::io::stdout().lock();
                let _ = stdout.write_all(&out).and_then(|()| stdout.flush());
                status
            }
        }
        _ => {
            let result = call.curl(&extra, method, &url, &config, None);
            if let (Some(session), Some(secret)) = (&vsphere, &secret) {
                crate::vsphere::logout(&call, session, secret);
            }
            result?.0
        }
    };
    match status {
        100..400 => Ok(()),
        status => Err(failed(format!("{what}: {}", http(status)))),
    }
}

/// A token in `header`: `Authorization` gets `Bearer TOKEN`, any other the
/// bare token.
fn send_token(config: &mut String, header: &str, token: &str) {
    let bearer = if header.eq_ignore_ascii_case("authorization") {
        ": Bearer "
    } else {
        ": "
    };
    option(config, "header", &[header, bearer, token]);
}

/// An HTTP status of 400 or more, or none, in words.
pub(crate) fn http(status: u16) -> String {
    match status {
        0 => "no HTTP response".into(),
        429 => errors::hint(
            "too many logins (HTTP 429)",
            "wait a minute, then try again",
        ),
        401 | 403 => errors::hint(
            format!("login refused (HTTP {status})"),
            "check the service's user: and auth: in roster.yml",
        ),
        _ => format!("HTTP {status}"),
    }
}

/// A token login: POST the user and password as JSON, and the token from
/// the reply. Its errors hold neither.
fn login(
    svc: &Service,
    call: &Call,
    user: &str,
    secret: &Secret,
) -> Result<Zeroizing<String>, Fail> {
    let what = call.what;
    let t = &svc.token;
    #[derive(serde::Serialize)]
    #[serde(untagged)]
    enum Field<'a> {
        Text(&'a str),
        Fixed(&'a serde_json::Value),
    }
    let mut fields: BTreeMap<&str, Field> = t
        .body
        .iter()
        .map(|(k, v)| (k.as_str(), Field::Fixed(v)))
        .collect();
    fields.insert(t.user_field.as_str(), Field::Text(user));
    fields.insert(t.password_field.as_str(), Field::Text(secret.expose()));
    let mut body = Zeroizing::new(Vec::new());
    serde_json::to_writer(&mut *body, &fields).map_err(|e| failed(format!("{what}: {e}")))?;
    let mut config = Zeroizing::new(String::new());
    option(
        &mut config,
        "data-raw",
        &[std::str::from_utf8(&body).unwrap_or_default()],
    );
    let url = format!("{}{}", call.base, t.login_path);
    let json = ["-H", "Content-Type: application/json"];
    let (status, reply) = call.curl(&json, "POST", &url, &config, Some(secret))?;
    let what = format!("{what}: token login to {}", t.login_path);
    if !(200..300).contains(&status) {
        return Err(failed(format!("{what}: {}", http(status))));
    }
    let mut reply: serde_json::Value = serde_json::from_slice(&reply)
        .map_err(|_| failed(format!("{what}: the reply isn't JSON")))?;
    let pointer = format!("/{}", t.token_field.replace('.', "/"));
    match reply.pointer_mut(&pointer).map(serde_json::Value::take) {
        Some(serde_json::Value::String(token)) if !token.is_empty() => Ok(Zeroizing::new(token)),
        _ => Err(failed(format!("{what}: no {} in the reply", t.token_field))),
    }
}

/// A service's calls: `what` names it in errors, `base` is its origin.
pub(crate) struct Call<'a> {
    pub what: &'a str,
    pub base: &'a str,
    pub insecure: bool,
}

impl Call<'_> {
    /// Run curl: METHOD URL, with `extra` arguments and `config` on stdin; its
    /// HTTP status (0: none) and, when `capture` is given, its stdout kept
    /// rather than printed, and `capture` masked in curl's errors. curl's own
    /// errors are told in roster's words.
    pub(crate) fn curl(
        &self,
        extra: &[&str],
        method: &str,
        url: &str,
        config: &str,
        capture: Option<&Secret>,
    ) -> Result<(u16, Zeroizing<Vec<u8>>), Fail> {
        let mut curl = crate::remote::command("curl");
        curl.args(["-q", "-sS", "--proto", "=http,https", "--max-redirs", "0"])
            .args([
                "-w",
                &format!("%{{stderr}}{MARK}%{{http_code}}\\n"),
                "-K",
                "-",
            ]);
        if self.insecure {
            curl.arg("-k");
        }
        curl.args(extra)
            .args(["-X", method, url])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped());
        if capture.is_some() {
            curl.stdout(Stdio::piped());
        }
        let mut child = curl.spawn().map_err(|e| Fail {
            code: 126,
            msg: format!("{}: {}", self.what, errors::spawn("curl", &e)),
        })?;
        let mut stdin = child.stdin.take().expect("piped");
        let _ = stdin.write_all(config.as_bytes());
        drop(stdin);
        let mut out = Zeroizing::new(Vec::new());
        let stdout = child.stdout.take();
        let (mut status, mut said) = (0, String::new());
        let keep = &mut out;
        std::thread::scope(|s| {
            if let Some(mut o) = stdout {
                s.spawn(move || o.read_to_end(keep));
            }
            for line in BufReader::new(child.stderr.take().expect("piped")).lines() {
                let line = line.unwrap_or_default();
                match line.strip_prefix(MARK) {
                    Some(code) => status = code.parse().unwrap_or(0),
                    None => match capture {
                        Some(c) => said += &(line.replace(c.expose(), "********") + "\n"),
                        None => said += &(line + "\n"),
                    },
                }
            }
        });
        let exit = child
            .wait()
            .map_err(|e| failed(format!("{}: curl: {}", self.what, errors::io(&e))))?;
        match exit.code() {
            Some(0) => Ok((status, out)),
            code => Err(failed(format!(
                "{}: {}",
                self.what,
                errors::curl(code.unwrap_or(0), &said, self.base)
            ))),
        }
    }
}
