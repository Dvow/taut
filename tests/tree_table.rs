//! End-to-end integration tests for [`TreeTable`] through the public API and [`Trial`].

use taut::testing::Trial;
use taut::{Column, Role, TreeItem, TreeTable, Ui};

#[derive(Clone)]
struct Entry {
    id: usize,
    parent: Option<usize>,
    name: &'static str,
    size: u64,
    kind: &'static str,
}

struct Browser {
    entries: Vec<Entry>,
    table: TreeTable,
    opened: Option<usize>,
}

impl Browser {
    fn new() -> Self {
        Self {
            entries: vec![
                Entry { id: 1, parent: None, name: "src", size: 420, kind: "Folder" },
                Entry { id: 2, parent: None, name: "Cargo.toml", size: 90, kind: "TOML" },
                Entry { id: 3, parent: None, name: "README.md", size: 310, kind: "Markdown" },
                Entry { id: 10, parent: Some(1), name: "main.rs", size: 120, kind: "Rust" },
                Entry { id: 11, parent: Some(1), name: "ui", size: 300, kind: "Folder" },
                Entry { id: 12, parent: Some(11), name: "panel.rs", size: 180, kind: "Rust" },
                Entry { id: 13, parent: Some(11), name: "table.rs", size: 120, kind: "Rust" },
            ],
            table: TreeTable::new(),
            opened: None,
        }
    }

    fn children(&self, parent: Option<usize>) -> Vec<TreeItem> {
        let mut kids: Vec<&Entry> = self.entries.iter().filter(|e| e.parent == parent).collect();
        if let Some(&(col, down)) = self.table.table.sort.first() {
            kids.sort_by(|a, b| {
                let ord = match col {
                    0 => a.name.cmp(b.name),
                    1 => a.size.cmp(&b.size),
                    _ => a.kind.cmp(b.kind),
                };
                if down { ord.reverse() } else { ord }
            });
        }
        kids.into_iter().map(|e| if self.entries.iter().any(|c| c.parent == Some(e.id)) { TreeItem::with_children(e.id, e.name) } else { TreeItem::new(e.id, e.name) }).collect()
    }

    fn entry(&self, id: usize) -> &Entry {
        self.entries.iter().find(|e| e.id == id).expect("entry")
    }
}

const COLUMNS: [Column<'static>; 3] = [Column::new("Name").grow(1.0), Column::new("Size").px(80.0), Column::new("Kind").px(90.0)];

fn describe(app: &mut Browser, ui: &mut Ui) {
    let entries = app.entries.clone();
    let sort = app.table.table.sort.first().copied();
    let resp = ui.tree_table_with(
        &mut app.table,
        &COLUMNS,
        24.0,
        |parent| {
            let mut kids: Vec<&Entry> = entries.iter().filter(|e| e.parent == parent).collect();
            if let Some((col, down)) = sort {
                kids.sort_by(|a, b| {
                    let ord = match col {
                        0 => a.name.cmp(b.name),
                        1 => a.size.cmp(&b.size),
                        _ => a.kind.cmp(b.kind),
                    };
                    if down { ord.reverse() } else { ord }
                });
            }
            kids.into_iter().map(|e| if entries.iter().any(|c| c.parent == Some(e.id)) { TreeItem::with_children(e.id, e.name) } else { TreeItem::new(e.id, e.name) }).collect()
        },
        |ui, tt, row| {
            let id = tt.item(row);
            let e = entries.iter().find(|e| e.id == id).unwrap();
            let r = ui.tree_table_row_with(tt, row, |ui| {
                ui.label(&format!("{} B", e.size));
                ui.note(e.kind);
            });
            if r.double_clicked {
                app.opened = Some(id);
            }
        },
    );
    if resp.changed {
        app.table.refresh();
    }
}

#[test]
fn tree_table_keyboard_navigation_sorting_and_accessibility() {
    let mut trial = Trial::new(Browser::new(), describe);
    assert_eq!(trial.app.table.len(), 3);
    assert!(trial.has(Role::Table, ""));
    assert!(trial.has(Role::Cell, "src"));
    assert!(trial.has(Role::Cell, "420 B"));
    assert!(!trial.has(Role::Cell, "main.rs"));

    // Click first row ("src"), expand with Right, descend to "main.rs", then expand "ui".
    let src_pt = trial.center_of(Role::Cell, "src");
    trial.click(src_pt);
    assert!(trial.app.table.tree.selection.contains(1));
    trial.key("Right");
    assert!(trial.app.table.is_expanded(0));
    assert_eq!(trial.app.table.len(), 5);
    assert!(trial.has(Role::Cell, "main.rs"));
    assert!(trial.has(Role::Cell, "ui"));

    // Verify level and expanded accessibility metadata on TableRow nodes.
    let rows: Vec<_> = trial.visible_access_nodes().iter().filter(|n| n.role == Role::TableRow).collect();
    assert_eq!(rows[0].level, 1);
    assert_eq!(rows[0].expanded, Some(true));
    assert_eq!(rows[1].level, 2);
    assert_eq!(rows[1].expanded, None);
    assert_eq!(rows[2].level, 2);
    assert_eq!(rows[2].expanded, Some(false));

    // Right again steps into first child ("main.rs"), Down moves to "ui", Right expands "ui".
    trial.key("Right");
    assert!(trial.app.table.tree.selection.contains(10));
    trial.key("Down");
    assert!(trial.app.table.tree.selection.contains(11));
    trial.key("Right");
    assert_eq!(trial.app.table.len(), 7);
    assert!(trial.has(Role::Cell, "panel.rs"));

    // Sort by Size ascending (`down == false`) and confirm expanded state survives refresh.
    trial.press(Role::ColumnHeader, "Size");
    assert_eq!(trial.app.table.table.sort, vec![(1, false)]);
    assert_eq!(trial.app.entry(trial.app.table.item(0)).name, "Cargo.toml");
    assert!(trial.has(Role::Cell, "panel.rs"), "expanded folders stay open across sort refresh");

    // Collapse "ui" via Left arrow.
    let ui_pt = trial.center_of(Role::Cell, "ui");
    trial.click(ui_pt);
    trial.key("Left");
    assert!(!trial.has(Role::Cell, "panel.rs"));
    assert_eq!(trial.app.children(None).len(), 3);
}
