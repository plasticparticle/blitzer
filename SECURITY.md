# Security policy

## Reporting a vulnerability

Please do not open a public issue. Use GitHub's private form:
**[Report a vulnerability](https://github.com/plasticparticle/blitzer/security/advisories/new)**.

Say which version or commit, what an attacker needs, what they gain, and how
to reproduce it. blitzer is maintained by one person in their spare time, so
there is no guaranteed response time. Please allow a fix to be released before
you publish details.

## Supported versions

Only the newest release and `main` get fixes.

## What counts

blitzer runs as your user and handles screenshots, which often hold secrets.
Of particular interest:

- a `.blitz` project or image file that runs code, writes outside its own
  files, or exhausts memory when opened;
- a redaction (blur, pixelate, fill) whose original content can be recovered
  from an exported PNG. The `.blitz` project refers to the untouched original
  by design: share the export, not the project;
- files with captures, history or recording state readable by other users;
- command injection through file names, configuration, window titles or URLs.

The session-bus service is open to every process of the same user, as the
session bus itself is. [docs/DBUS.md](docs/DBUS.md) describes that exposure.
