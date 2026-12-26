use crate::git::{self, Item, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub type Expanded = HashSet<PathBuf>;

pub fn reveal(expanded: &mut Expanded, target: &Path) {
    expanded.extend(
        target
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_owned),
    );
}

pub fn scan(repo: &Path, expanded: &Expanded, staged: bool) -> Result<Vec<Item>> {
    flatten(git::scan(repo, Path::new(""), staged)?, expanded, |path| {
        git::scan(repo, path, staged)
    })
}

fn flatten(
    roots: Vec<Item>,
    expanded: &Expanded,
    mut children: impl FnMut(&Path) -> Result<Vec<Item>>,
) -> Result<Vec<Item>> {
    let mut pending = roots;
    pending.reverse();
    let mut rows = Vec::with_capacity(pending.len());
    while let Some(item) = pending.pop() {
        if item.dir && expanded.contains(&item.path) {
            pending.extend(children(&item.path)?.into_iter().rev());
        }
        rows.push(item);
    }
    Ok(rows)
}

pub fn parent(rows: &[Item], pos: usize) -> Option<usize> {
    let path = rows.get(pos)?.path.parent()?;
    if path.as_os_str().is_empty() {
        return None;
    }
    rows[..pos].iter().rposition(|row| row.path == path)
}

pub fn collapse(rows: &mut Vec<Item>, pos: usize, expanded: &mut Expanded) {
    let path = &rows[pos].path;
    expanded.retain(|dir| !dir.starts_with(path));
    let count = rows[pos + 1..]
        .iter()
        .take_while(|row| row.path.starts_with(path))
        .count();
    rows.drain(pos + 1..pos + 1 + count);
}

#[test]
fn reveal_and_collapse_preserve_siblings() {
    let mut open = Expanded::new();
    reveal(&mut open, Path::new("src/ui/view.rs"));
    let item = |path: &str, dir| Item {
        path: path.into(),
        dir,
        code: b'?',
        count: 1,
    };
    let mut rows = flatten(
        vec![item("src", true), item("src2", true)],
        &open,
        |p| match p.to_str().unwrap() {
            "src" => Ok(vec![item("src/ui", true), item("src/main.rs", false)]),
            "src/ui" => Ok(vec![item("src/ui/view.rs", false)]),
            _ => panic!("unexpected scan"),
        },
    )
    .unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(parent(&rows, 2), Some(1));
    assert_eq!(parent(&rows, 3), Some(0));
    collapse(&mut rows, 0, &mut open);
    assert!(open.is_empty());
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].path, Path::new("src2"));
}
