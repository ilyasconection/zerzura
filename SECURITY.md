# Security policy

## Supported versions

Only the latest release gets security fixes. Check that you run it before you report.

## Report a vulnerability

Use GitHub private vulnerability reporting: open the **Security** tab of this repository and choose
**Report a vulnerability**. Please do not open a public issue, discussion or pull request for a security problem.

Say which version of Zerzura and Windows you use, which mode (Safe or Bypass), whether administrator rights are on, what
you did, and what happened. Leave out your token and your passwords.

## What counts

- Using the server without the token.
- Reaching the server from another computer while it listens on `127.0.0.1`.
- The assistant, or text on the screen, turning on Bypass or administrator rights, or answering a question of Zerzura.
- A step that Safe should ask about and does without asking, when nothing unusual is needed to get there.
- The assistant seeing a password that you gave to Zerzura.
- A program getting administrator rights through Zerzura while `zerzura admin` is off.
- An update installed without your click.

## Known limits

These are described in the [README](README.md#security) and are not new findings:

- Whoever has the token and can reach the port controls your desktop. With administrator rights on, they are also an
  administrator of the computer.
- A program that already runs under your account can do everything you can.
- Safe is a net, not a guarantee.
- The connection is plain HTTP, so it is not protected on a network.
- Text in a web page or document can try to steer the assistant.
- The password guard has [known gaps](README.md#passwords).
- `zerzura.exe` is not signed.
