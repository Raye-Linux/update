# Raye Update

System updates for Raye Linux. They are looked for in the background,
downloaded on their own, and installed when you restart, the way Windows
does it. Firmware updates come from fwupd.

- `src/` the service and its command line tool
- `data/` systemd units and settings
- `docs/` how the state file and the archive work
- `tests/` the tests

## Test

    python3 -m pytest tests

To build the package: `dpkg-buildpackage -b -us -uc`.

## Packages and help

Package: `raye-update`. The tag `raye-update/<version>` marks the commit a version was built from; older versions may have none.
Every published file is also in [package-files](https://github.com/Raye-Linux/package-files/releases).

- Where everything is: [the map of Raye's repositories](https://github.com/Raye-Linux)
- Send a change: [CONTRIBUTING.md](CONTRIBUTING.md)
- Ask a question: `#development` on [Discord](https://discord.gg/rayelinux)
- Report a bug: [an issue here](https://github.com/Raye-Linux/update/issues)

## License

GPL-3.0-or-later (`LICENSE`).

## Links

- Website: https://rayelinux.com
- Discord: https://discord.gg/rayelinux (questions, bug reports, news)
