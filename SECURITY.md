# Security

Portwyn runs untrusted Windows software. Security-sensitive areas include the
virtual machine monitor, shared folders, graphics command processing, package
verification and desktop integration. Isolation reduces access to macOS but
does not guarantee that malicious software cannot exploit a vulnerability.

The app draws games in separate renderer processes under a macOS sandbox
that reaches only their own files and shader caches and has no network
access. The exception is the OpenGL drawing behind **Experimental** desktop
graphics: the desktop, and games set to the options that need it, are drawn
inside the virtual machine monitor, outside that sandbox. With **Standard (Recommended)**, the desktop is drawn
by the sandboxed renderer too.

Only share folders a game needs. Prefer read-only access and keep backups.
See [Shared folders](docs/FILES_AND_CLIPBOARD.md#shared-folders)
for how Portwyn marks newly created files on macOS.
Guest SSH and the recovery console are available only in developer builds.
Do not run unfamiliar programs with access
to sensitive files.

## Reporting a vulnerability

Email [security@portwyn.app](mailto:security@portwyn.app) or open the
repository's [Security](../../security) tab on GitHub and choose
**Report a vulnerability**. Keep the report private and leave out
credentials and personal logs.

An initial report should identify the affected version, the affected component,
and a minimal reproduction. Include the expected security boundary and what
crossed it. Remove personal data from supporting files.

## Supported versions

Portwyn is a pre-release project. There is no long-term security support schedule.
Use the latest available release and review its release notes before updating.
