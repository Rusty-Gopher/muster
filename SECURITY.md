# Reporting a vulnerability

Open the repository's **Security** tab and choose **Report a vulnerability**.
If that button is missing, open an issue that only asks for a private contact.
Never put details of the problem in a public issue.

Once you have a private channel, include

- the output of `muster --version` and how you installed it
- your distribution and terminal
- the steps that show the problem, using made-up hosts and files

Remove credentials, host names, inventories, logs and terminal output first.

Fixes go into the latest release. Muster is not a sandbox: programs in a pane
run as you and can read your files. See [Security](GUIDE.md#security).
