# Swiftree 0.1.2 · Git TUI

Swiftree is a terminal interface for Git built with Rust and Ratatui. Browse changes in two directory trees, preview diffs, and stage files or entire folders. You can also manage local branches, review commit history, and work with stashes.

Swiftree targets macOS and Linux. Version 0.1.2 passed release builds, unit tests, and interactive terminal tests on Apple Silicon Macs. Linux remains unverified.

## Build and run

Use a recent stable Rust toolchain, a C compiler for the bundled Oniguruma library, and Git 2.25 or later. The benchmark script also requires Python 3. The first build needs access to crates.io or a local dependency cache.

From the repository root, run the tests and build the release binary.

```sh
cargo test
cargo build --release
```

To run Swiftree as `gtui` from any directory, make sure `~/.local/bin` is on your `PATH` and create a symlink.

```sh
mkdir -p ~/.local/bin
ln -s "$PWD/target/release/swiftree" ~/.local/bin/gtui
```

The `swiftree` binary accepts the same arguments as `gtui`. Try it in a temporary repository first.

```sh
gtui                    # Open the current repository or show recent repositories
gtui ~/Case/my-repo     # Open a specific repository
gtui "../my repo/src"   # Find the repository root from a subdirectory
gtui -- -repo           # Open a directory whose name starts with a dash
gtui --version          # Print the installed version (also -V)
gtui --help             # Show command-line usage
```

## Open and switch repositories

Pass multiple directories to open them in one session. The first repository becomes active.

```sh
gtui ~/Case/api ~/Case/client "../shared tools"
```

| Key | Action |
| --- | --- |
| `Ctrl+O` | Open recent repositories from any view |
| `o` or click the main header | List open and recent repositories with their full paths |
| `n` | Open a local path from the main screen or repository list |
| `c` in the repository list | Clone a repository and open the new worktree |
| `1`–`9` | Switch directly to a numbered repository |
| `Ctrl+W` | Close the active repository |
| `w` in the repository list | Close the highlighted open repository |
| `x` on a recent entry | Forget the path without changing any files |
| `q` on the main screen | Quit the entire session |

In the list, use `↑` / `↓` or `j` / `k` and press `Enter`, or click a repository to switch. When entering a path, type spaces without quotes. Relative paths use the directory where you launched Swiftree. You can also use `~/`. Press `Ctrl+U` to clear the input or `Esc` to cancel.

The path prompt lists matching directories as you type. Press `Tab` to complete a unique match or fill the shared prefix. If several directories match, use `↑` / `↓` to highlight one. Press `Tab` or click a suggestion to browse inside it, or press `Enter` to open it. Type a leading dot to show hidden directories.

For example, if `~/Case/` contains only one directory beginning with `swift`, type `~/Case/swift`, press `Tab`, then press `Enter`.

Opening a subdirectory of an open worktree focuses that entry. Linked worktrees have separate entries. Switching refreshes both trees and restores the active pane, cursor paths, and expanded folders. Multi-selection marks clear when switching. Closing a repository leaves its files and Git index untouched. Closing the last repository exits Swiftree. Swiftree starts each session with only the repositories you open.

### Clone a repository

Press `Ctrl+O`, then `c`. Enter an SSH URL, HTTPS URL, or local Git path. In the second prompt, type a **new directory** for the clone. Use `Tab` to complete parent directories. Press `Enter` to clone and open it in this session. Existing destinations are left untouched.

Swiftree uses Git’s configured authentication. Set up an SSH agent or Git credential helper before transferring data. Use URLs without embedded credentials. Interactive password prompts are disabled.

### Recent repositories

Press `Ctrl+O` from any view to open the picker with the most recent unopened worktree highlighted. Press `Esc` to return to the previous view or input. The picker lists open worktrees first, followed by recent ones in order of last use. Click an entry or press `Enter` to reopen it. Running `gtui` interactively outside a Git repository opens this picker directly. If a repository has moved, press `x` to forget the old path and `n` to open the new one.

Swiftree saves up to 20 distinct worktree paths locally in `$XDG_STATE_HOME/swiftree/recent`, defaulting to `~/.local/state/swiftree/recent`. Only paths are saved. Closing a repository keeps it in the recent list.

## Review changes

The header shows the Swiftree version, repository number, name, and current branch. **Worktree** lists unstaged changes in the upper left. **Staged** lists changes ready to commit below it. The staged file count includes files inside collapsed folders.

The status letter and filename share a color, even on the highlighted row. Added files (`A`) are green, modified files (`M`) yellow, deleted files (`D`) red, untracked files (`?`) light blue, unmerged files (`U`) bright red, and type changes (`T`) magenta. A folder marked `*` contains mixed statuses. The preview title shows the selected file’s path.

Press `Tab` or click a tree to focus it. The ▶ marker identifies the active tree. Both trees start fully expanded. Each remembers its cursor and the folders you collapse, even after refreshing or switching repositories. A partially staged file appears in both trees. Select it in Worktree to see what remains unstaged or in Staged to see what the next commit will include.

| Key | Action |
| --- | --- |
| `j` / `k` or `↓` / `↑` | Move down or up one row |
| `Shift+↓` / `Shift+↑` | Move 10 rows, stopping at either end |
| `Enter` | Expand or collapse a folder |
| `l` / `→` | Expand a folder or move to its first child |
| `h` / `←` | Collapse a folder or move to its parent |
| `/` or `Ctrl+P` | Find a changed file in the active tree |
| `Ctrl+T` | Return to the previous location after a search |
| `PgUp` / `PgDn` | Scroll the preview |
| `[` / `]` | Jump to the previous or next diff hunk |
| `Space` | Stage or unstage the selection |
| `d` | Review a discard request in Worktree |
| `c` | Enter a one-line commit message |
| `r` | Refresh both trees immediately |
| `?` / `q` | Show shortcuts or quit |

Diff previews show **old** and **new** line numbers beside the patch. Context lines show both numbers. Deletions show only the old number, and additions show only the new number. The numbers stay in place when you pan horizontally in history or stash previews.

The finder matches filenames and path fragments using case-insensitive fuzzy search. Use the arrow keys or `Shift+↑` / `Shift+↓` to select a match. Press `Enter` or click a result to expand its path and preview the file. Press `Esc` to cancel.

Click a file to preview it or a folder to toggle it. The mouse wheel scrolls the tree, preview, or finder under the pointer.

**Committing always includes all staged changes**, regardless of which files you marked. Press `Enter` to submit the message or `Esc` to cancel. Both trees refresh after staging, unstaging, discarding, or committing.

### Syntax highlighting

Swiftree uses your terminal’s ANSI palette for code in Worktree, Staged, history, branch, and stash previews. Green `+` and red `-` markers and line numbers identify additions and deletions. Untracked source files also get highlighting.

Swiftree detects each file independently by filename or extension. It can also recognize a script from its shebang when the first line is visible. Supported formats include C and C++, Rust, Python, Go, JavaScript, TypeScript, JSX, TSX, Java, C#, Kotlin, Swift, Ruby, PHP, shell scripts, HTML, CSS, SQL, JSON, YAML, TOML, Markdown, Dockerfiles, and Makefiles. Swiftree treats `.h` as C and `.ino` as C++.

Unknown formats use the standard preview. Each diff hunk starts with fresh parser state, so comments or strings that begin outside the visible context may have incomplete highlighting. Highlighting works offline using syntect and two-face. Run `gtui --syntax-licenses` for bundled syntax and theme notices.

### Automatic refresh

Swiftree watches the active worktree and Git metadata for changes from editors and other Git clients. It groups rapid edits into a single background refresh. The trees, current diff, branch label, finder, and open history, branch, or stash list update automatically. Inactive repositories refresh when you switch to them.

A refresh preserves folded folders, the selected path, and marks on files that still have changes. Updates wait while you enter a message, confirm an action, select a range, or use the repository picker. Press `v` again to finish a range. Swiftree checks for missed events every 30 seconds and polls every two seconds if filesystem monitoring cannot start.

## Select multiple files

- Press `x` or Ctrl+click to toggle an individual item.
- Press `v` to start a range. Move with the arrow keys or `j` / `k`, or hold Shift with the arrows to move 10 rows at a time. Press `v` again to keep the range. Shift+click also selects a range.
- Press `Ctrl+A` to select everything in the active tree, including changes inside collapsed folders. Press `Esc` to clear marks. Switching trees also clears them.
- A ✓ marks a selection. A ◐ marks a folder with selected descendants. Collapsing a folder preserves marks. Selecting a whole folder counts it once, including its descendants.

Press `Space` to stage or unstage marked items. If the selection includes an entire folder, press `y` to confirm. Failed items stay marked for retry. If your terminal intercepts modified clicks, use `x` and `v` instead.

## Discard and recover changes

In Worktree, select files or folders and press `d`. Review the path or affected file count, then press `y` to confirm or `Esc` to cancel. **Discarding a folder affects all unstaged changes beneath it**, including collapsed subfolders.

Swiftree backs up modified tracked files before restoring them from the index. It moves untracked files into the backup directory. Staged changes and ignored untracked files remain untouched. To discard staged edits, unstage them first and review them in Worktree.

The status bar shows the backup location. From the repository root, list backups with the newest first.

```sh
ls -dt "$(git rev-parse --git-dir)"/swiftree-discard-*
```

To recover a file, copy it from the backup directory to its original relative path. Backups remain until you remove them. Files already deleted from the working tree have no contents to back up. Folder operations run in batches, so check both the working tree and the backup directory if an error occurs.

## Branches, remotes, history, and stashes

Use `↑` / `↓`, `j` / `k`, `Shift+↑` / `Shift+↓`, or the mouse to select an entry. Press `Esc` to cancel input or go back.

### Local branches (`b`)

Press `Enter` to switch branches, `n` to create and switch to a new branch, or `r` to rename the selected branch. Press `d` and confirm with `y` to delete a branch merged into the current HEAD. You cannot delete the current branch.

Highlight a branch to see its commits on the right. The checked-out branch is marked with `*` in the list. The commit table names the branch you are inspecting. Browsing leaves the worktree unchanged.

- Press `Tab` or click a commit to focus history. Use `↑` / `↓` or `j` / `k` to update the changed-file tree and patch below it. Press `PgUp` to see the commit details above the patch.
- Press `Tab` again to inspect individual files. Another `Tab` returns to the branch list. `Esc` moves back one level.
- In the history pane, `Enter` zooms the preview. Only `Enter` in the branch list switches branches. Press `g` to open the full history view.

### Remotes (`R`)

Press **Shift+R** on the main screen. Select a remote heading to see its URL and the current branch’s upstream status. The `*` marks its upstream branch. Ahead/behind counts and remote branch history use local tracking refs. Press `f` to update them from the server.

| Key | Action |
| --- | --- |
| `n` | Add a remote by name and URL, then use `f` to fetch branches |
| `r` / `d` | Rename or remove the selected remote heading locally |
| `f` | Fetch the selected remote without pruning or changing the checkout |
| `p` | Pull into the current local branch, fast-forward only |
| `P` | Push the current local branch without forcing |
| `Enter` on a branch | Create and switch to a new local branch tracking the selected remote branch |
| `Tab` / `g` | Inspect commits, changed files, and diffs or open the full log |

For pull and push, select the remote heading or the matching branch. Swiftree uses the configured upstream branch on that remote, otherwise the current local branch name. A first push sets the upstream if none is configured. Review the direction and branch names, then press `y` to confirm or `Esc` to cancel. Divergent histories require manual reconciliation.

Removing a remote deletes its local tracking refs and configuration. The repository on the server is unchanged. Browsing and automatic refresh never trigger a fetch.

### Commit history (`g`)

From the main screen, press `g` to browse the latest 100 commits starting at HEAD. Press `m` to load another 100. The full-width table shows the subject, author, and local commit time in separate columns. Narrow terminals hide the short commit ID first. **Committed (local)** uses the committer timestamp, which can differ from the author date after a rebase or cherry-pick.

Below the table, **Changed files** groups the selected commit’s files into an expanded directory tree. Folder counts include all changed files beneath them. File names and status letters share a color. Added files (`A`) are green, modified files (`M`) yellow, deleted files (`D`) red, renamed files (`R`) cyan, and type changes (`T`) magenta. Renames show the previous path. The right edge shows line counts or `bin` for binary files.

- Select a commit to see the author’s name and email, commit time with seconds and UTC offset, full commit ID, message, change totals, and patch.
- Press `Tab` or click a changed file to see its individual patch. Use `↑` / `↓` or `j` / `k` to browse the tree. Press `Tab` again to return to the commit overview.
- Select a folder to preview changes beneath it. Click the folder or press `Enter` to toggle it. Use `h` / `←` to collapse or move to the parent, and `l` / `→` to expand or move to the first child.
- Merge commits show changes relative to their first parent. The file list remains available even if the overview patch is truncated.

On a commit, file, or stash, press `Enter` to toggle the full-width preview. Scroll vertically with `PgUp` / `PgDn` or the mouse wheel and jump between hunks with `[` / `]`. Use `←` / `→` to pan horizontally in full-width mode.

### Stashes (`s`)

Press `n` to stash tracked changes, including staged edits, or `u` to include untracked files too. Enter an optional message and press `Enter` to save. Both commands operate on the entire repository regardless of your selection.

Select a stash and press `a` to apply and keep it, `p` to apply and remove it on success, or `d` to drop it without applying. Each action requires confirmation with `y`. If a conflict occurs, inspect the working tree and stash list before retrying.

## Performance and limitations

Swiftree builds both trees from repository-wide Git listings. Opening a repository lists all changed paths, including untracked files, without starting a Git process for each folder. The finder temporarily loads changed paths for the active tree. Git writes run one at a time in the background. Previews wait 75 ms after navigation and discard stale results.

Previews are limited to 128 KiB per read and 600 characters per line. Swiftree does not currently support interactive signing, editing merge conflicts, or operating on nested repositories.

## Benchmarks

```sh
python3 bench.py                                          # Measure Git alone
python3 bench.py "$PWD/target/release/swiftree" | tee results.txt
gtui --bench ../my-repo                                   # Measure an existing repository
```

`bench.py` creates three temporary repositories. Each contains 100,000 new files with distinct one-line C macros.

| Layout | New files |
| --- | --- |
| Nested | 100 files in each of 1,000 new directories |
| Flat | 100,000 files in one directory |
| Mixed | 100 files in each of 1,000 existing directories |

The script runs each timed Git read five times and each write once. [baseline.txt](baseline.txt) contains local Git timings.

When given the release binary, the script also measures loading time, time to first draw, and the 95th percentile of 500 redraws at each sampled directory level before and after staging. Ratatui's `TestBackend` simulates a 120 × 40 terminal and excludes real terminal I/O.

## Development

Run `cargo fmt` and `cargo test` after making changes. In a temporary repository, check tree switching, staging and unstaging, folder confirmation, committing, and preview scrolling. When updating benchmarks, verify that the final mixed-layout results are complete. Pay particular attention to mixed-directory scans and disk activity during the first `git add`.
