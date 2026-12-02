# Security policy

## Reporting a vulnerability

Please report security problems privately, not in a public issue: use
[Report a vulnerability](https://github.com/gluffis/goat-herdr/security/advisories/new)
on the repository's Security tab. Include the goat-herdr version
(`goat-herdr --version`), your OS, and the steps that show the problem.

goat-herdr is maintained by one person in their spare time, so there is no
response deadline, but every private report is read.

Problems that also exist in upstream herdr should also be reported to
[herdrdev/herdr](https://github.com/herdrdev/herdr).

## Supported versions

Only the latest release gets fixes. goat-herdr has no self-update; install the
newest `.deb` or macOS `.pkg` from the
[releases page](https://github.com/gluffis/goat-herdr/releases).

## What goat-herdr trusts

A goat-herdr server runs as your user, and every client of its sockets is you.
The sockets are owner-only (mode 0600), and the API is meant to give full
control of your sessions: clients can type into panes and run commands.
Things you configure or install also run as you by design: custom commands
from your config, plugins, and agent integrations.

So these are vulnerabilities:

- another user, or a process without access to your account, connecting to
  your server or reading its sockets, logs or state;
- a remote machine you connect to over SSH gaining more than the terminal
  access you gave it;
- terminal output (escape sequences, kitty graphics, hyperlinks) running
  commands, reading files, or writing outside the terminal;
- release packages that differ from the source they were built from.

These are not, on their own: a client of your own socket changing your
sessions, or a command, plugin or config you set up running with your
permissions.
