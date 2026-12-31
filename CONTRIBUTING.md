# Contributing to Byteshell

Thanks for helping! Bug reports, fixes and small improvements are welcome.

## What fits

Byteshell stays small on purpose. Please open an issue before you write a new feature, so you do not
spend time on something that cannot be merged. These limits stay:

- **No accounts, AI or telemetry.** Without your yes the app never goes online by itself, and then only to
  ask GitHub for the newest version.
- **Two themes:** Graphite and Paper.
- **Few libraries.** A new one needs a very good reason; a little code of our own is usually better.
- **Low memory use**, and nothing running when nothing happens.
- **Mac and Linux.** A change has to work on both, or leave the other one as it was.

## Report a bug

Look through the [open issues](https://github.com/pyshawon/byteshell/issues) first. Then tell us:

- your system and its version; on Linux also the desktop, and whether it runs Wayland or X11
- the version of Byteshell (Settings, About)
- what you did, what happened, and what you expected
- a screenshot, if it is something you can see

Remove server names, addresses and passwords from what you post.

**Security problems:** do not describe them in a public issue. Use "Report a vulnerability" on the
[Security page](https://github.com/pyshawon/byteshell/security).

## Send a change

The README says what you need to [build it](README.md#build-it-yourself). `cargo run` starts it.

1. Fork the project and make a branch.
2. Keep to one fix or feature, in simple, readable code.
3. Add a test where one makes sense, and try the change in the app itself.
4. Run these; all must pass without warnings. GitHub runs them too, on Mac and Linux:

   ```
   cargo fmt --check
   cargo test
   cargo clippy --all-targets -- -D warnings
   ```

5. Update the README if something works differently for the user.
6. In the pull request, say what you changed and on which system you tried it. If you could only try
   one, say so.

Your work is released under the [MIT licence](LICENSE), like the rest.
