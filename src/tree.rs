use crate::git::{self, Item, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

// Only explicit user folds are stored. New paths start open in both panes.
pub type Collapsed = HashSet<PathBuf>;

pub fn reveal(collapsed: &mut Collapsed, target: &Path) {
    for ancestor in target.ancestors().skip(1) {
        collapsed.remove(ancestor);
    }
}

pub fn scan(repo: &Path, base: &Path, collapsed: &Collapsed, staged: bool) -> Result<Vec<Item>> {
    Ok(visible(git::scan(repo, base, staged)?, collapsed))
}

pub fn visible(mut rows: Vec<Item>, collapsed: &Collapsed) -> Vec<Item> {
    if !collapsed.is_empty() {
        // Path ordering places each directory immediately before all its descendants.
        let mut hidden: Option<PathBuf> = None;
        rows.retain(|item| {
            if hidden
                .as_ref()
                .is_some_and(|dir| item.path.starts_with(dir))
            {
                return false;
            }
            hidden = (item.dir && collapsed.contains(&item.path)).then(|| item.path.clone());
            true
        });
    }
    rows
}

pub fn parent(rows: &[Item], pos: usize) -> Option<usize> {
    let path = rows.get(pos)?.path.parent()?;
    if path.as_os_str().is_empty() {
        return None;
    }
    rows[..pos].iter().rposition(|row| row.path == path)
}

pub fn collapse(rows: &mut Vec<Item>, pos: usize, collapsed: &mut Collapsed) {
    let path = &rows[pos].path;
    collapsed.insert(path.clone());
    let count = rows[pos + 1..]
        .iter()
        .take_while(|row| row.path.starts_with(path))
        .count();
    rows.drain(pos + 1..pos + 1 + count);
}

#[test]
fn both_panes_start_expanded_and_keep_independent_folds() {
    let repo = std::env::temp_dir().join(format!("swiftree-folds-{}", std::process::id()));
    std::fs::create_dir(&repo).unwrap();
    git::init_test_repo(&repo);
    for parent in ["src/ui", "src2"] {
        std::fs::create_dir_all(repo.join(parent)).unwrap();
        std::fs::write(repo.join(parent).join("file"), "staged").unwrap();
    }
    let root = Path::new("");
    let mut folds = Collapsed::new();
    let folder = scan(&repo, root, &folds, false).unwrap().remove(0);
    assert!(git::change_many(&repo, &[folder], false).failed.is_empty());
    std::fs::write(repo.join("src/ui/file"), "edited").unwrap();
    std::fs::write(repo.join("src/ui/new"), "new").unwrap();
    let mut rows = scan(&repo, root, &folds, false).unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r.path.to_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "src",
            "src/ui",
            "src/ui/file",
            "src/ui/new",
            "src2",
            "src2/file"
        ]
    );
    assert_eq!(parent(&rows, 2), Some(1));
    assert_eq!(rows[0].count, 2);
    assert_eq!(rows[0].code, b'*');
    collapse(&mut rows, 1, &mut folds);
    assert_eq!(scan(&repo, root, &folds, false).unwrap(), rows);
    let mut staged = scan(&repo, root, &Collapsed::new(), true).unwrap();
    assert_eq!(staged[2].path, Path::new("src/ui/file"));
    let mut staged_folds = Collapsed::new();
    collapse(&mut staged, 0, &mut staged_folds);
    assert_eq!(scan(&repo, root, &staged_folds, true).unwrap(), staged);
    collapse(&mut rows, 0, &mut folds);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].path, Path::new("src2"));
    let children = scan(&repo, Path::new("src"), &folds, false).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].path, Path::new("src/ui"));
    reveal(&mut folds, Path::new("src/ui/file"));
    assert!(folds.is_empty());
    assert_eq!(staged_folds.len(), 1);
    std::fs::remove_dir_all(repo).unwrap();
}
