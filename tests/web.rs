//! `roster web HOST [SERVICE] METHOD PATH`: curl calls a Host's API with its
//! stored Login, which reaches curl only as a config on stdin.
mod common;
use common::Sandbox;

const PASSWORD: &str = "pw-web-5c1e-made-up";

/// box-a has an `api` service with a basic Login from env:API_PASS.
fn sandbox(name: &str) -> Sandbox {
    let mut s = Sandbox::new(name);
    s.write(
        "roster.yml",
        "defaults: {user: admin}\ngroups:\n  lab:\n    hosts:\n      box-a:\n        \
         ip: 10.0.0.5\n        services:\n          \
         api: {port: 8443, user: ops, auth: env:API_PASS}\n          \
         token: {url: \"http://10.0.0.5:8080/ui\", login: bearer, auth: env:API_TOKEN}\n          \
         open: {port: 80, login: none}\n          \
         self: {port: 9443, scheme: https, verify: false, login: none}\n          \
         ssh-only: 2222\n      \
         box-b: {ip: 10.0.0.6, web: \"https://10.0.0.6\", auth: env:API_PASS}\n      \
         box-c: 10.0.0.7\n",
    );
    s.set_env("API_PASS", PASSWORD);
    s
}

fn read(s: &Sandbox, file: &str) -> String {
    std::fs::read_to_string(s.home.join(file)).unwrap_or_default()
}

/// curl's argv, one call per entry.
fn calls(s: &Sandbox) -> Vec<Vec<String>> {
    read(s, "curl.log")
        .split_terminator("\n\n")
        .map(|c| c.lines().map(String::from).collect())
        .collect()
}

fn argv(rest: &[&str]) -> Vec<String> {
    let fixed = [
        "-q",
        "-sS",
        "--proto",
        "=http,https",
        "--max-redirs",
        "0",
        "-w",
        "%{stderr}roster-http-status:%{http_code}\\n",
        "-K",
        "-",
    ];
    fixed.iter().chain(rest).map(|a| a.to_string()).collect()
}

#[test]
fn basic_login_goes_to_curl_as_a_config_on_stdin() {
    let mut s = sandbox("web-basic");
    s.set_env("FAKE_CURL_BODY", "{\"ok\": true}\n");
    let out = s.roster(&["web", "box-a", "api", "GET", "/v1/status"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, "{\"ok\": true}\n");
    assert_eq!(out.stderr, "");
    assert_eq!(
        calls(&s),
        [argv(&["-X", "GET", "https://10.0.0.5:8443/v1/status"])]
    );
    assert_eq!(
        read(&s, "curl.stdin"),
        format!("user = \"ops:{PASSWORD}\"\n")
    );
}

#[test]
fn bearer_login_is_an_authorization_header_in_the_config() {
    let mut s = sandbox("web-bearer");
    s.set_env("API_TOKEN", "tok-9d2b-made-up");
    let out = s.roster(&["web", "box-a", "token", "POST", "/api/v2/jobs?x=1"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        calls(&s),
        [argv(&[
            "-X",
            "POST",
            "http://10.0.0.5:8080/api/v2/jobs?x=1"
        ])],
        "the service URL's own path is dropped: PATH starts at the origin"
    );
    assert_eq!(
        read(&s, "curl.stdin"),
        "header = \"Authorization: Bearer tok-9d2b-made-up\"\n"
    );
}

#[test]
fn quotes_backslashes_and_newlines_are_escaped_in_the_config() {
    let mut s = sandbox("web-quote");
    s.set_env("API_PASS", "a\"b\\c\nuser = x");
    let out = s.roster(&["web", "box-a", "api", "GET", "/"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        read(&s, "curl.stdin"),
        "user = \"ops:a\\\"b\\\\c\\nuser = x\"\n"
    );
}

#[test]
fn an_http_error_status_exits_1() {
    let mut s = sandbox("web-404");
    s.set_env("FAKE_CURL_STATUS", "404");
    s.set_env("FAKE_CURL_BODY", "not found\n");
    let out = s.roster(&["web", "box-a", "api", "GET", "/nope"]);
    assert_eq!(out.code, 1);
    assert_eq!(out.stdout, "not found\n", "the body still shows");
    assert_eq!(out.stderr, "roster: box-a api: HTTP 404\n");
    s.set_env("FAKE_CURL_STATUS", "403");
    let out = s.roster(&["web", "box-a", "api", "GET", "/nope"]);
    assert_eq!(
        out.stderr,
        "roster: box-a api: login refused (HTTP 403)\n  \
         hint: check the service's user: and auth: in roster.yml\n"
    );
    s.set_env("FAKE_CURL_STATUS", "399");
    assert_eq!(s.roster(&["web", "box-a", "api", "GET", "/"]).code, 0);
}

#[test]
fn a_path_that_could_leave_the_origin_is_refused() {
    let s = sandbox("web-path");
    for path in [
        "v1/status",
        "//10.0.0.66/x",
        "/a/../b",
        "/..",
        "/x?next=http://10.0.0.66/",
        "/a b",
        "/a\\b",
        "/a\nb",
    ] {
        let out = s.roster(&["web", "box-a", "api", "GET", path]);
        assert_eq!(out.code, 2, "{path:?}: {}", out.stderr);
        assert!(out.stderr.contains("PATH"), "{path:?}: {}", out.stderr);
    }
    assert_eq!(read(&s, "curl.log"), "", "curl never ran");
}

#[test]
fn without_service_the_web_service_is_used() {
    let s = sandbox("web-default");
    let out = s.roster(&["web", "box-b", "GET", "/"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(calls(&s), [argv(&["-X", "GET", "https://10.0.0.6/"])]);
    assert_eq!(
        read(&s, "curl.stdin"),
        format!("user = \"admin:{PASSWORD}\"\n"),
        "the legacy web: field takes the Host's user and auth"
    );
}

#[test]
fn login_none_sends_no_credential() {
    let s = sandbox("web-none");
    let out = s.roster(&["web", "box-a", "open", "DELETE", "/x"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(calls(&s), [argv(&["-X", "DELETE", "http://10.0.0.5/x"])]);
    assert_eq!(read(&s, "curl.stdin"), "");
}

#[test]
fn unknown_hosts_services_and_bad_words_stop_before_curl() {
    let s = sandbox("web-unknown");
    let cases: [(&[&str], i32, &str); 7] = [
        (&["web", "box-z", "GET", "/"], 1, "no Host named 'box-z'"),
        (
            &["web", "box-a", "nope", "GET", "/"],
            1,
            "box-a has no service 'nope'",
        ),
        (
            &["web", "box-a", "ssh-only", "GET", "/"],
            1,
            "box-a ssh-only has no http(s) URL",
        ),
        (
            &["web", "box-c", "GET", "/"],
            1,
            "box-c has no web service: name one",
        ),
        (&["web", "box-a", "api", "get", "/"], 2, "METHOD"),
        (&["web", "box-a", "api", "-X", "/"], 2, "-X"),
        (&["web", "box-a"], 2, "web needs HOST [SERVICE] METHOD PATH"),
    ];
    for (args, code, msg) in cases {
        let out = s.roster(args);
        assert_eq!(out.code, code, "{args:?}: {}", out.stderr);
        assert!(out.stderr.contains(msg), "{args:?}: {}", out.stderr);
    }
    assert_eq!(read(&s, "curl.log"), "", "curl never ran");
}

#[test]
fn a_body_headers_and_insecure_tls_reach_curl() {
    let s = sandbox("web-body");
    let out = s.roster(&[
        "web",
        "-H",
        "Accept: application/json",
        "box-a",
        "api",
        "PUT",
        "/v1/x",
        "-d",
        "{\"name\": \"a\\\"b\"}",
        "-k",
        "-H",
        "X-Trace: 1",
    ]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        calls(&s),
        [argv(&["-k", "-X", "PUT", "https://10.0.0.5:8443/v1/x"])],
        "headers and body never reach curl's argv"
    );
    let config = format!(
        "user = \"ops:{PASSWORD}\"\nheader = \"Accept: application/json\"\nheader = \"X-Trace: 1\"\n\
         data-raw = \"{{\\\"name\\\": \\\"a\\\\\\\"b\\\"}}\"\n"
    );
    assert_eq!(
        read(&s, "curl.stdin"),
        config,
        "a literal body goes in the config, so @ in it is never a file"
    );
    // --stdin: the same body and headers as JSON on roster's stdin, so they
    // never reach roster's argv either.
    std::fs::remove_file(s.home.join("curl.stdin")).unwrap();
    std::fs::remove_file(s.home.join("curl.parent")).unwrap();
    s.write(
        "request.json",
        &serde_json::json!({"body": "{\"name\": \"a\\\"b\"}", "headers": ["Accept: application/json", "X-Trace: 1"]})
            .to_string(),
    );
    let run = format!(
        "exec '{}' web --stdin -k box-a api PUT /v1/x <request.json",
        common::bin("roster").display()
    );
    let out = s.run(std::path::Path::new("/bin/sh"), &["-c", &run]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(read(&s, "curl.stdin"), config);
    let parent = read(&s, "curl.parent").replace('\0', " ");
    assert!(
        !parent.contains("Trace") && !parent.contains("name"),
        "{parent}"
    );
}

#[test]
fn a_body_from_a_file_and_verify_false() {
    let s = sandbox("web-file");
    let out = s.roster(&["web", "box-a", "self", "POST", "/", "-d", "@body.json"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        calls(&s),
        [argv(&[
            "-k",
            "--data-binary",
            "@body.json",
            "-X",
            "POST",
            "https://10.0.0.5:9443/"
        ])]
    );
    let out = s.roster(&["web", "box-a", "self", "POST", "/", "-d", "@-"]);
    assert_eq!(out.code, 2, "stdin carries the config: {}", out.stderr);
}

/// Every file under `dir`, recursively.
fn files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(files(&path));
        } else {
            all.push(path);
        }
    }
    all
}

#[test]
fn the_credential_never_leaks() {
    let mut s = sandbox("web-secrets");
    let token = "tok-31f7-made-up";
    s.set_env("API_TOKEN", token);
    s.set_env("FAKE_CURL_STATUS", "500");
    for service in ["api", "token"] {
        let out = s.roster(&["web", "box-a", service, "POST", "/x", "-d", "{}"]);
        assert_eq!(out.code, 1, "{}", out.stderr);
        for secret in [PASSWORD, token] {
            assert!(!out.stdout.contains(secret) && !out.stderr.contains(secret));
        }
    }
    let stdin = read(&s, "curl.stdin");
    assert!(stdin.contains(token), "the fake got the last one: {stdin}");
    let env = read(&s, "curl.env");
    assert!(env.contains("HOME="), "the fake saved its environment");
    for secret in [PASSWORD, token] {
        assert!(!read(&s, "curl.log").contains(secret), "argv");
        assert!(!env.contains(secret), "curl's environment");
        for file in files(&s.home) {
            if file.ends_with("curl.stdin") {
                continue;
            }
            let bytes = std::fs::read(&file).unwrap();
            let hit = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!hit, "a credential is in {}", file.display());
        }
    }
}

/// curl's own words never show: each failure is one line of roster's.
#[test]
fn a_failed_connection_is_said_plainly_and_exits_1() {
    let verify = "  hint: if you trust it, give the service `verify: false` in roster.yml, \
                  or pass -k\n";
    for (exit, curl_says, want) in [
        (
            "7",
            "curl: (7) Failed to connect to 10.0.0.5 port 8443 after 0 ms: Connection refused",
            "nothing is listening on 10.0.0.5:8443\n".to_string(),
        ),
        (
            "28",
            "curl: (28) Connection timed out after 10002 milliseconds",
            "can't reach 10.0.0.5:8443 (timed out)\n".into(),
        ),
        (
            "7",
            "curl: (7) Failed to connect to 10.0.0.5 port 8443 after 3 ms: No route to host",
            "can't reach 10.0.0.5:8443 (no route)\n".into(),
        ),
        (
            "6",
            "curl: (6) Could not resolve host: 10.0.0.5",
            "can't resolve 10.0.0.5\n  hint: check the service's url: in roster.yml\n".into(),
        ),
        (
            "60",
            "curl: (60) SSL certificate problem: self-signed certificate\n\
             More details here: https://curl.se/docs/sslcerts.html\n\n\
             curl failed to verify the legitimacy of the server and therefore could not\n\
             establish a secure connection to it.",
            format!(
                "the certificate of https://10.0.0.5:8443 isn't trusted (self-signed certificate)\n{verify}"
            ),
        ),
        (
            "52",
            "curl: (52) Empty reply from server",
            "10.0.0.5:8443 closed the connection without a reply\n".into(),
        ),
        (
            "35",
            "\x1b[1mcurl: (35) TLS connect error: error:0A00010B:SSL routines::wrong version number\x1b[0m",
            "curl: TLS connect error: error:0A00010B:SSL routines::wrong version number\n".into(),
        ),
    ] {
        let mut s = sandbox("web-down");
        s.set_env("FAKE_CURL_EXIT", exit);
        s.set_env("FAKE_CURL_ERROR", curl_says);
        let out = s.roster(&["web", "box-a", "api", "GET", "/"]);
        assert_eq!(out.code, 1);
        assert_eq!(
            out.stderr,
            format!("roster: box-a api: {want}"),
            "{curl_says}"
        );
    }
}

const TOKEN: &str = "tok-7a3e-made-up";

/// box-t has a `web` service with a Login from env:API_PASS and FIELDS
/// added to its entry; `acme` is `hub` (a token login with the default
/// fields) through `web_login_names`.
fn token_sandbox(name: &str, fields: &str) -> Sandbox {
    let mut s = Sandbox::new(name);
    s.write(
        "roster.yml",
        &format!(
            "web_login_names: {{acme: hub}}\ndefaults: {{user: admin}}\ngroups:\n  lab:\n    \
             hosts:\n      box-t:\n        ip: 10.0.0.9\n        services:\n          \
             web: {{url: \"https://10.0.0.9\", verify: false, user: ops, auth: env:API_PASS{fields}}}\n"
        ),
    );
    s.set_env("API_PASS", PASSWORD);
    s.set_env(
        "FAKE_CURL_TOKEN_BODY",
        &format!("{{\"access_token\": \"{TOKEN}\"}}"),
    );
    s
}

/// The JSON body of the token login, from its curl config.
fn login_body(s: &Sandbox) -> serde_json::Value {
    let config = read(s, "curl.login.stdin");
    let body = config
        .strip_prefix("data-raw = \"")
        .and_then(|b| b.strip_suffix("\"\n"))
        .unwrap_or_else(|| panic!("{config}"))
        .replace("\\\"", "\"");
    serde_json::from_str(&body).unwrap()
}

#[test]
fn a_hub_login_named_by_web_login_names_posts_json_then_sends_the_token() {
    let mut s = token_sandbox("web-hub", ", login: acme");
    s.set_env("FAKE_CURL_BODY", "[]\n");
    let out = s.roster(&["web", "box-t", "GET", "/api/v1/things"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, "[]\n", "the login reply isn't printed");
    assert_eq!(out.stderr, "");
    assert_eq!(
        calls(&s),
        [
            argv(&[
                "-k",
                "-H",
                "Content-Type: application/json",
                "-X",
                "POST",
                "https://10.0.0.9/api/auth/login"
            ]),
            argv(&["-k", "-X", "GET", "https://10.0.0.9/api/v1/things"]),
        ]
    );
    assert_eq!(
        login_body(&s),
        serde_json::json!({"username": "ops", "password": PASSWORD})
    );
    assert_eq!(
        read(&s, "curl.stdin"),
        format!("header = \"Authorization: Bearer {TOKEN}\"\n")
    );
}

#[test]
fn a_token_login_takes_its_path_fields_and_header_from_the_service() {
    let mut s = token_sandbox(
        "web-token-fields",
        ", login: token, login_path: /v2/session, token_field: data.token, \
         user_field: login, password_field: secret, token_header: X-Auth-Token",
    );
    s.set_env("FAKE_CURL_LOGIN_PATH", "/v2/session");
    s.set_env(
        "FAKE_CURL_TOKEN_BODY",
        &format!("{{\"data\": {{\"token\": \"{TOKEN}\", \"ttl\": 600}}}}"),
    );
    let out = s.roster(&["web", "box-t", "web", "-k", "DELETE", "/v2/x"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(calls(&s)[0].last().unwrap(), "https://10.0.0.9/v2/session");
    assert_eq!(
        login_body(&s),
        serde_json::json!({"login": "ops", "secret": PASSWORD})
    );
    assert_eq!(
        read(&s, "curl.stdin"),
        format!("header = \"X-Auth-Token: {TOKEN}\"\n"),
        "a header other than Authorization gets the bare token"
    );
}

#[test]
fn login_hub_is_a_token_login_and_an_unknown_login_is_named() {
    let s = token_sandbox("web-hub-plain", ", login: hub");
    let out = s.roster(&["web", "box-t", "GET", "/"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        read(&s, "curl.stdin"),
        format!("header = \"Authorization: Bearer {TOKEN}\"\n")
    );
    let s = token_sandbox("web-login-unknown", ", login: sso");
    let out = s.roster(&["web", "box-t", "web", "GET", "/"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "roster: box-t web: login: sso isn't a login roster knows\n  \
         hint: use one of basic, bearer, token, unifi, vsphere, openvpnas, none, \
         or map the name to one in web_login_names\n"
    );
    assert_eq!(read(&s, "curl.log"), "", "no call, and no vault lookup");
    let out = s.roster(&["ls", "--json", "box-t"]);
    assert!(out.stdout.contains("\"login\":\"sso\""), "{}", out.stdout);
}

#[test]
fn a_refused_login_or_a_reply_without_a_token_stops_before_the_request() {
    let mut s = token_sandbox("web-token-refused", ", login: acme");
    s.set_env("FAKE_CURL_LOGIN_STATUS", "401");
    let out = s.roster(&["web", "box-t", "GET", "/x"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "roster: box-t web: token login to /api/auth/login: login refused (HTTP 401)\n  \
         hint: check the service's user: and auth: in roster.yml\n"
    );
    assert_eq!(out.stdout, "", "the login reply isn't printed");
    assert_eq!(calls(&s).len(), 1, "only the login ran");
    s.set_env("FAKE_CURL_LOGIN_STATUS", "200");
    s.set_env("FAKE_CURL_TOKEN_BODY", "{\"error\": \"nope\"}");
    let out = s.roster(&["web", "box-t", "GET", "/x"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "roster: box-t web: token login to /api/auth/login: no access_token in the reply\n"
    );
    s.set_env("FAKE_CURL_TOKEN_BODY", "<html>login</html>");
    let out = s.roster(&["web", "box-t", "GET", "/x"]);
    assert!(
        out.stderr.contains("the reply isn't JSON"),
        "{}",
        out.stderr
    );
    assert_eq!(calls(&s).len(), 3, "never the request");
}

#[test]
fn the_password_and_the_token_never_leak() {
    let mut s = token_sandbox("web-token-secrets", ", login: acme");
    // A server that echoes the password back in its reply.
    s.set_env(
        "FAKE_CURL_TOKEN_BODY",
        &format!("{{\"access_token\": \"{TOKEN}\", \"echo\": \"{PASSWORD}\"}}"),
    );
    s.set_env("FAKE_CURL_STATUS", "500");
    let out = s.roster(&["web", "box-t", "GET", "/x"]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    s.set_env("FAKE_CURL_LOGIN_STATUS", "403");
    let refused = s.roster(&["web", "box-t", "GET", "/x"]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    for out in [out, refused] {
        for secret in [PASSWORD, TOKEN] {
            assert!(!out.stdout.contains(secret) && !out.stderr.contains(secret));
        }
    }
    assert!(read(&s, "curl.login.stdin").contains(PASSWORD));
    assert!(read(&s, "curl.stdin").contains(TOKEN));
    // The scripted reply is the test's own variable, not roster's doing.
    let env = read(&s, "curl.env");
    let env: Vec<_> = env.lines().filter(|l| !l.starts_with("FAKE_")).collect();
    for secret in [PASSWORD, TOKEN] {
        assert!(!read(&s, "curl.log").contains(secret), "argv");
        assert!(
            !env.iter().any(|l| l.contains(secret)),
            "curl's environment"
        );
        for file in files(&s.home) {
            let own = ["curl.stdin", "curl.login.stdin", "curl.env"];
            if own.iter().any(|f| file.ends_with(f)) {
                continue;
            }
            let bytes = std::fs::read(&file).unwrap();
            let hit = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!hit, "a credential is in {}", file.display());
        }
    }
}

const COOKIE: &str = "jwt-4b8e-made-up";
const CSRF: &str = "csrf-77a0-made-up";

/// box-u is a UniFi OS console: its `web` service has `login: unifi` and a
/// Login from env:API_PASS; the fake console answers a login with the
/// TOKEN cookie and the CSRF token in its headers (curl's `-D -`).
fn unifi_sandbox(name: &str) -> Sandbox {
    let mut s = Sandbox::new(name);
    s.write(
        "roster.yml",
        "defaults: {user: admin}\ngroups:\n  lab:\n    hosts:\n      box-u:\n        ip: 10.0.0.1\n        \
         services:\n          \
         web: {url: \"https://10.0.0.1\", verify: false, login: unifi, user: ops, auth: env:API_PASS}\n",
    );
    s.set_env("API_PASS", PASSWORD);
    s.set_env(
        "FAKE_CURL_TOKEN_BODY",
        &format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
             Set-Cookie: TOKEN={COOKIE}; path=/; samesite=strict; secure; httponly\r\n\
             X-CSRF-Token: {CSRF}\r\n\r\n{{\"username\": \"ops\"}}"
        ),
    );
    s
}

fn session_file(s: &Sandbox) -> std::path::PathBuf {
    s.home.join(".cache/roster/sessions/box-u-web.json")
}

fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn unifi_config() -> String {
    format!("header = \"Cookie: TOKEN={COOKIE}\"\nheader = \"X-CSRF-Token: {CSRF}\"\n")
}

#[test]
fn a_unifi_login_sends_the_cookie_and_csrf_token_and_keeps_the_session() {
    let mut s = unifi_sandbox("web-unifi");
    s.set_env("FAKE_CURL_BODY", "{\"data\": []}\n");
    let out = s.roster(&["web", "box-u", "GET", "/proxy/network/api/self"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout, "{\"data\": []}\n",
        "the login reply isn't printed"
    );
    assert_eq!(out.stderr, "");
    let request = argv(&["-k", "-X", "GET", "https://10.0.0.1/proxy/network/api/self"]);
    assert_eq!(
        calls(&s),
        [
            argv(&[
                "-k",
                "-D",
                "-",
                "-H",
                "Content-Type: application/json",
                "-X",
                "POST",
                "https://10.0.0.1/api/auth/login"
            ]),
            request.clone(),
        ]
    );
    assert_eq!(
        login_body(&s),
        serde_json::json!({"username": "ops", "password": PASSWORD, "rememberMe": false})
    );
    assert_eq!(read(&s, "curl.stdin"), unifi_config());
    let file = session_file(&s);
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(file.parent().unwrap()), 0o700);

    // The next call uses the kept session: no login.
    let out = s.roster(&["web", "box-u", "web", "POST", "/api/x", "-d", "{}"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout, "{\"data\": []}\n",
        "a kept session's reply is printed"
    );
    assert_eq!(calls(&s).len(), 3, "one more call, not a login");
    assert_eq!(
        read(&s, "curl.stdin"),
        unifi_config() + "data-raw = \"{}\"\n"
    );
}

#[test]
fn a_kept_unifi_session_the_console_rejects_logs_in_again_once() {
    let mut s = unifi_sandbox("web-unifi-relogin");
    assert_eq!(s.roster(&["web", "box-u", "GET", "/x"]).code, 0);
    s.set_env("FAKE_CURL_STATUS", "401");
    s.set_env("FAKE_CURL_BODY", "{\"error\": \"expired\"}\n");
    let out = s.roster(&["web", "box-u", "GET", "/x"]);
    assert_eq!(out.code, 1);
    let paths: Vec<_> = calls(&s)
        .iter()
        .map(|c| c.last().unwrap().clone())
        .collect();
    assert_eq!(
        paths,
        [
            "https://10.0.0.1/api/auth/login",
            "https://10.0.0.1/x",
            "https://10.0.0.1/x",
            "https://10.0.0.1/api/auth/login",
            "https://10.0.0.1/x"
        ],
        "kept session, then a new login and one retry"
    );
    assert_eq!(out.stdout, "{\"error\": \"expired\"}\n", "printed once");
    assert!(
        out.stderr.contains("login refused (HTTP 401)"),
        "{}",
        out.stderr
    );
}

#[test]
fn a_unifi_session_is_kept_under_xdg_runtime_dir_and_only_when_private() {
    let mut s = unifi_sandbox("web-unifi-runtime");
    let run = s.home.join("run");
    std::fs::create_dir(&run).unwrap();
    s.set_env("XDG_RUNTIME_DIR", run.to_str().unwrap());
    assert_eq!(s.roster(&["web", "box-u", "GET", "/x"]).code, 0);
    let file = run.join("roster/sessions/box-u-web.json");
    assert_eq!(mode(&file), 0o600);
    assert!(!session_file(&s).exists());
    // A session others can read isn't used: it is removed and a new login made.
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(s.roster(&["web", "box-u", "GET", "/x"]).code, 0);
    assert_eq!(calls(&s).len(), 4, "logged in again");
    assert_eq!(mode(&file), 0o600);
}

#[test]
fn a_refused_unifi_login_or_one_without_a_cookie_stops_before_the_request() {
    let mut s = unifi_sandbox("web-unifi-refused");
    s.set_env("FAKE_CURL_LOGIN_STATUS", "429");
    let out = s.roster(&["web", "box-u", "GET", "/x"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "roster: box-u web: unifi login to /api/auth/login: too many logins (HTTP 429)\n  \
         hint: wait a minute, then try again\n"
    );
    s.set_env("FAKE_CURL_LOGIN_STATUS", "200");
    s.set_env(
        "FAKE_CURL_TOKEN_BODY",
        "HTTP/1.1 200 OK\r\nSet-Cookie: other=1\r\n\r\n{}",
    );
    let out = s.roster(&["web", "box-u", "GET", "/x"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "roster: box-u web: unifi login to /api/auth/login: no TOKEN cookie in the reply\n"
    );
    assert_eq!(out.stdout, "", "the login reply isn't printed");
    assert_eq!(calls(&s).len(), 2, "never the request");
    assert!(!session_file(&s).exists());
}

#[test]
fn the_unifi_password_and_session_never_leak() {
    let mut s = unifi_sandbox("web-unifi-secrets");
    s.set_env("FAKE_CURL_STATUS", "500");
    for _ in 0..2 {
        let out = s.roster(&["web", "box-u", "GET", "/x"]);
        assert_eq!(out.code, 1, "{}", out.stderr);
        for secret in [PASSWORD, COOKIE, CSRF] {
            assert!(!out.stdout.contains(secret) && !out.stderr.contains(secret));
        }
    }
    // The cookie and CSRF token are in the scripted reply, a multi-line
    // FAKE_ variable, so only the password is looked for in curl's env.
    assert!(
        !read(&s, "curl.env").contains(PASSWORD),
        "curl's environment"
    );
    for secret in [PASSWORD, COOKIE, CSRF] {
        assert!(!read(&s, "curl.log").contains(secret), "argv");
    }
    let session = std::fs::read_to_string(session_file(&s)).unwrap();
    assert!(
        !session.contains(PASSWORD),
        "the session file holds no password"
    );
    for file in files(&s.home) {
        let own = [
            "curl.stdin",
            "curl.login.stdin",
            "curl.env",
            "box-u-web.json",
        ];
        if own.iter().any(|f| file.ends_with(f)) {
            continue;
        }
        let bytes = std::fs::read(&file).unwrap();
        for secret in [PASSWORD, COOKIE, CSRF] {
            let hit = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!hit, "a credential is in {}", file.display());
        }
    }
}

#[test]
fn an_openvpnas_login_asks_for_an_admin_token_and_sends_it_in_its_header() {
    let mut s = token_sandbox("web-openvpnas", ", login: openvpnas");
    s.set_env("FAKE_CURL_LOGIN_PATH", "/api/auth/login/userpassword");
    s.set_env(
        "FAKE_CURL_TOKEN_BODY",
        &format!("{{\"auth_token\": \"{TOKEN}\"}}"),
    );
    let out = s.roster(&["web", "box-t", "GET", "/api/status"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        calls(&s)[0].last().unwrap(),
        "https://10.0.0.9/api/auth/login/userpassword"
    );
    assert_eq!(
        login_body(&s),
        serde_json::json!({"username": "ops", "password": PASSWORD, "request_admin": true})
    );
    assert_eq!(
        read(&s, "curl.stdin"),
        format!("header = \"X-OpenVPN-As-AuthToken: {TOKEN}\"\n")
    );
}

#[test]
fn login_body_adds_fixed_fields_to_a_token_login() {
    let s = token_sandbox(
        "web-login-body",
        ", login: token, login_body: {client: roster, remember: false, ttl: 60}",
    );
    let out = s.roster(&["web", "box-t", "GET", "/"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        login_body(&s),
        serde_json::json!({"username": "ops", "password": PASSWORD,
            "client": "roster", "remember": false, "ttl": 60})
    );
    // Only scalars: anything else leaves the service out.
    let s = token_sandbox("web-login-body-bad", ", login: token, login_body: {a: [1]}");
    let out = s.roster(&["web", "box-t", "web", "GET", "/"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("no service 'web'"), "{}", out.stderr);
}

#[test]
fn a_bearer_login_uses_token_header() {
    let s = token_sandbox(
        "web-bearer-header",
        ", login: bearer, token_header: X-API-KEY",
    );
    let out = s.roster(&["web", "box-t", "GET", "/"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(calls(&s).len(), 1, "no login call");
    assert_eq!(
        read(&s, "curl.stdin"),
        format!("header = \"X-API-KEY: {PASSWORD}\"\n")
    );
}

#[test]
fn ls_json_says_which_services_have_a_stored_login() {
    let s = sandbox("web-has-login");
    let out = s.roster(&["ls", "--json", "box-a"]);
    let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    let has: Vec<(String, bool)> = v["hosts"][0]["services"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let name = s["name"].as_str().unwrap().to_string();
            (name, s["has_login"].as_bool().unwrap())
        })
        .collect();
    let want = [
        ("api", true),
        ("token", true),
        ("open", false),
        ("self", false),
    ];
    for (name, login) in want {
        assert!(has.contains(&(name.into(), login)), "{name}: {has:?}");
    }
}

const SOAP_COOKIE: &str = "soap-5d2c-made-up";
const SOAP_PASSWORD: &str = "pw<&>\"-made-up";

/// box-v has an `api` service with `login: vsphere`; the fake curl scripts
/// the version, service content and Login replies, then the call's.
fn vsphere_sandbox(name: &str, login_status: &str, login_reply: &str) -> Sandbox {
    let mut s = Sandbox::new(name);
    s.write(
        "roster.yml",
        "defaults: {user: admin}\ngroups:\n  lab:\n    hosts:\n      box-v:\n        \
         ip: 10.0.0.8\n        services:\n          \
         api: {url: \"https://10.0.0.8\", verify: false, login: vsphere, user: root, auth: env:API_PASS}\n",
    );
    s.set_env("API_PASS", SOAP_PASSWORD);
    s.write(
        "replies/1",
        "<namespaces><namespace><name>urn:vim25</name><version>8.0.3.0</version></namespace></namespaces>",
    );
    s.write(
        "replies/2",
        "<returnval><sessionManager type=\"SessionManager\">ha-sessionmgr</sessionManager></returnval>",
    );
    s.write("replies/3", login_reply);
    s.write("replies/3.status", login_status);
    s.write("replies/4", "<CurrentTimeResponse/>");
    let replies = s.home.join("replies");
    s.set_env("FAKE_CURL_REPLIES", replies.to_str().unwrap());
    s
}

#[test]
fn a_vsphere_login_takes_a_soap_session_makes_the_call_and_logs_out() {
    let login = format!(
        "HTTP/1.1 200 OK\r\nSet-Cookie: vmware_soap_session=\"{SOAP_COOKIE}\"; Path=/; HttpOnly\r\n\r\n<ok/>"
    );
    let s = vsphere_sandbox("web-vsphere", "200", &login);
    let out = s.roster(&[
        "web",
        "box-v",
        "api",
        "POST",
        "/sdk",
        "-d",
        "<urn:CurrentTime/>",
    ]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout, "<CurrentTimeResponse/>",
        "only the call's reply"
    );
    let calls = calls(&s);
    assert_eq!(calls.len(), 5, "versions, content, login, call, logout");
    assert_eq!(
        calls[0],
        argv(&[
            "-k",
            "-X",
            "GET",
            "https://10.0.0.8/sdk/vimServiceVersions.xml"
        ])
    );
    let action = "SOAPAction: urn:vim25/8.0.3.0";
    let xml = "Content-Type: text/xml; charset=utf-8";
    let sdk = "https://10.0.0.8/sdk";
    assert_eq!(
        calls[2],
        argv(&["-k", "-D", "-", "-H", xml, "-H", action, "-X", "POST", sdk])
    );
    let login = read(&s, "curl.stdin.3");
    assert!(
        login.contains("<urn:userName>root</urn:userName>")
            && login.contains("<urn:password>pw&lt;&amp;&gt;&quot;-made-up</urn:password>")
            && login.contains("ha-sessionmgr"),
        "{login}"
    );
    assert_eq!(
        calls[3],
        argv(&["-k", "-H", action, "-H", xml, "-X", "POST", sdk])
    );
    let call = read(&s, "curl.stdin.4");
    let cookie = format!("header = \"Cookie: vmware_soap_session=\\\"{SOAP_COOKIE}\\\"\"\n");
    assert!(call.starts_with(&cookie), "{call}");
    assert!(
        call.contains("<soapenv:Body><urn:CurrentTime/></soapenv:Body>"),
        "a bare call gets its envelope: {call}"
    );
    let logout = read(&s, "curl.stdin.5");
    assert!(
        logout.starts_with(&cookie) && logout.contains("<urn:Logout>"),
        "{logout}"
    );
    // Neither the password nor the session shows.
    for secret in [SOAP_PASSWORD, SOAP_COOKIE] {
        assert!(!out.stdout.contains(secret) && !out.stderr.contains(secret));
        assert!(!read(&s, "curl.log").contains(secret), "argv");
    }
    assert!(!read(&s, "curl.env").contains(SOAP_PASSWORD));
}

#[test]
fn a_refused_vsphere_login_stops_before_the_call() {
    let fault = "<soapenv:Fault><faultstring>Cannot complete login due to an incorrect \
                 user name or password.</faultstring></soapenv:Fault>";
    let s = vsphere_sandbox(
        "web-vsphere-refused",
        "500",
        &format!("HTTP/1.1 500 Internal Server Error\r\n\r\n{fault}"),
    );
    let out = s.roster(&["web", "box-v", "api", "GET", "/sdk"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "roster: box-v api: vsphere login to /sdk: login refused: Cannot complete login \
         due to an incorrect user name or password.\n"
    );
    assert_eq!(calls(&s).len(), 3);
}
