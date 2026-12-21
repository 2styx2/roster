# roster

roster knows a team's network: the Hosts in one Inventory, their logins in the vault, and how to reach them without anyone, Claude included, seeing a secret. roster-server shares that knowledge from one machine, so the Hosts themselves need no roster and no vault.

## Language

### The network

**Inventory**:
The one `roster.yml` that lists the Hosts, their groups and their logins.
_Avoid_: config, hosts file

**Host**:
A machine listed in the Inventory.
_Avoid_: node, target, VM (when meaning any Host)

**Box**:
A machine that runs roster itself and holds a vault session.
_Avoid_: client, workstation

**Mesh**:
The Hosts of a group that can ssh directly to each other.

### Sharing roster

**Server**:
The one Box that runs roster-server and serves Callers; the only place the vault session lives.
_Avoid_: roster box, bastion, jump host, gateway

**Caller**:
Anything that signs in to the Server to have roster act for it.
_Avoid_: client, user, agent

**Host Caller**:
A Caller that is a Host, used by Claude sessions running on that Host.

**Person Caller**:
A Caller that is one person's own machine.

**Scope**:
The groups or Hosts a Caller may have the Server act on.
_Avoid_: permissions, ACL, access list

**Admin**:
A person who may unlock and lock the Server and add or remove Callers.
_Avoid_: operator (roster's word for anyone using roster)
