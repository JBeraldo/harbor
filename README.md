# Harbor

[![CI](https://github.com/JBeraldo/harbor/actions/workflows/ci.yml/badge.svg)](https://github.com/JBeraldo/harbor/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-GPLv3-blue)](LICENSE)

Harbor is a native desktop database client built with Rust and GPUI. Connect to MySQL, MariaDB, PostgreSQL or SQLite to browse data and run SQL.

Harbor 0.1.0 is being prepared as a beta release. See the [beta release notes](docs/beta-release.md) for known limitations and migration details.

## Get started

Install [Rust](https://rustup.rs/) 1.100 or later and the [platform prerequisites](docs/development/building.md), then run:

```sh
git clone https://github.com/JBeraldo/harbor.git
cd harbor
cargo run --locked
```

Open Connection Manager, add a connection and select **Save and connect**. Double-click a table in the explorer to browse it, or open a SQL console to run a query.

## Documentation

The [documentation wiki](docs/README.md) has guides for connections, table editing, transactions, backups, building and development.

See [CONTRIBUTING.md](CONTRIBUTING.md) for pull requests and contribution rules.

## License

Harbor is licensed under [GPL-3.0-only](LICENSE).
