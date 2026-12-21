# rosup-core

The library behind [rosup](https://crates.io/crates/rosup), a Cargo-style
package manager for ROS 2. It reads and edits `package.xml` and
`rosup.toml`, resolves dependencies against rosdep, rosdistro and package
repositories, builds ament packages, and computes ROS environments.

Most users want the `rosup` command-line tool:

```sh
cargo install rosup --locked
```

See the [user guide](https://github.com/jerry73204/rosup/tree/main/docs/guide).
The library API follows the CLI's needs and may change between minor
versions.
