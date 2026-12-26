# Repository Guidelines

## Project Structure

Swiftree is a Rust 2021 terminal interface for Git on macOS and Linux.

- `src/main.rs` manages Ratatui rendering, Crossterm input, background task replies, and the `--bench` mode.
- `src/git.rs` runs Git commands, groups changes by directory, generates previews, and handles staging and commits. Its unit tests live alongside the implementation.
- `bench.py` creates temporary repositories for performance tests. `baseline.txt` records local Git timings.

## Build, Test, and Development Commands

Use recent stable Rust, Git 2.25+, and Python 3. Run these commands from the project root.

- `cargo fmt` formats Rust sources with rustfmt.
- `cargo test` runs the Rust test suite.
- `cargo build --release` builds the optimized executable at `target/release/swiftree`.
- `python3 bench.py "$PWD/target/release/swiftree"` measures Git operations, loading, and rendering across three layouts with 100,000 new files each. Omit the binary argument to measure Git alone.

For manual testing, run the following from the project root. The subshell launches Swiftree in a disposable repository.

```sh
binary="$PWD/target/release/swiftree"
(cd "$(mktemp -d)" && git init -q && mkdir src && echo sample > src/demo.txt && "$binary")
```

## Coding Style and Naming

Use four-space indentation, `snake_case` for functions and variables, and `UpperCamelCase` for types such as `View` and `Item`. Keep Git operations in `src/git.rs`. Use `Path` and `PathBuf` for filesystem operations and reserve lossy string conversion for display. Preserve literal Git path handling for filenames like `file [1].c`.

## Testing Guidelines

Use Rust’s built-in `#[test]` harness and descriptive names such as `workflow_in_temporary_repo`. Run that test alone with `cargo test workflow_in_temporary_repo`. Isolate tests that change the working directory or environment because parallel tests share process state.

For UI changes, verify Tab switching, Space staging and unstaging, directory confirmation, preview scrolling, and commit cancellation. Submitting a commit includes all staged changes.

## Commits and Pull Requests

The repository has no commit history yet. Use short imperative subjects such as `Preserve literal paths when staging files`. In pull requests, describe the behavior change, link relevant issues, and list checks run. Include terminal screenshots for visible changes and before-and-after timings for performance work.
