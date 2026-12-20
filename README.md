# flygraph-core

`flygraph-core` is a Rust library.

The library stores an append-only graph in SQLite.

A store file uses format 7. `open` creates a store or loads a store. `open_existing` loads a store that already exists. `open` and `open_existing` reject a store of another format.

`RETIRED_KIND` is `flygraph:retired`. `LEASE_KIND` is `flygraph:lease`. `retire_node` and `retire_edge` retire a node or an edge.

Read the usage guide in [docs/guide.md](docs/guide.md).

The crate documentation shows the same guide.
