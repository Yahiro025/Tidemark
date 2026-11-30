//! Pure shelf model: item states, grouping, and drag-out eligibility.
//!
//! Files and text land here in drop order and never move: removing one item
//! leaves the rest exactly where they were, and a later drop takes the next
//! name. Ten items is the v1 cap, matching the shelf strip; `persist = false`
//! means the app empties the shelf on exit.
//!
//! Nothing here may touch GPUI or Win32.

use serde::{Deserialize, Serialize};

/// v1 cap. Ten slots fit one shelf row at every supported scale.
pub const MAX_SHELF_ITEMS: usize = 10;

/// Longest text label kept from a text drop, in characters.
const TEXT_LABEL_CHARS: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShelfItemKind {
    File,
    Text,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShelfItem {
    /// Monotonic per shelf session; stable across removal and reordering.
    pub id: u64,
    /// Display name, already disambiguated.
    pub name: String,
    /// Full path for a file, the raw text for a text drop.
    pub source: String,
    pub kind: ShelfItemKind,
}

/// What `ShelfModel::snapshot` writes and `restore` reads. Serializable so a
/// `persist = true` shelf survives a restart without a second schema.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShelfSnapshot {
    pub persist: bool,
    pub items: Vec<ShelfItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShelfModel {
    persist: bool,
    next_id: u64,
    items: Vec<ShelfItem>,
}

impl ShelfModel {
    pub fn new(persist: bool) -> Self {
        Self {
            persist,
            next_id: 1,
            items: Vec::new(),
        }
    }

    pub fn persist(&self) -> bool {
        self.persist
    }

    /// False means the shelf is cleared when the app exits.
    pub fn should_clear_on_exit(&self) -> bool {
        !self.persist
    }

    pub fn set_persist(&mut self, persist: bool) {
        self.persist = persist;
    }

    pub fn items(&self) -> &[ShelfItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.items.len() >= MAX_SHELF_ITEMS
    }

    /// Appends a dropped file. Returns its id, or `None` when the shelf is full.
    /// A repeated path is kept as a second item with a disambiguated name: two
    /// copies of the same file are two drops, and hiding one would lose a drop.
    pub fn add_path(&mut self, path: &str) -> Option<u64> {
        let name = unique_name(&file_display_name(path), |taken| self.name_taken(taken));
        self.push(name, path, ShelfItemKind::File)
    }

    /// Appends a dropped text selection. Empty text is rejected.
    pub fn add_text(&mut self, text: &str) -> Option<u64> {
        let label = text_display_name(text)?;
        let name = unique_name(&label, |taken| self.name_taken(taken));
        self.push(name, text, ShelfItemKind::Text)
    }

    pub fn remove(&mut self, id: u64) -> bool {
        match self.items.iter().position(|item| item.id == id) {
            Some(index) => {
                self.items.remove(index);
                true
            }
            None => false,
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn snapshot(&self) -> ShelfSnapshot {
        ShelfSnapshot {
            persist: self.persist,
            items: self.items.clone(),
        }
    }

    /// Restores a saved shelf, dropping anything past the cap and re-issuing
    /// ids so a corrupt file cannot collide with a later drop.
    pub fn restore(snapshot: ShelfSnapshot) -> Self {
        let mut model = ShelfModel::new(snapshot.persist);
        for item in snapshot.items.into_iter().take(MAX_SHELF_ITEMS) {
            let id = model.next_id;
            model.next_id += 1;
            model.items.push(ShelfItem {
                id,
                name: item.name,
                source: item.source,
                kind: item.kind,
            });
        }
        model
    }

    fn name_taken(&self, candidate: &str) -> bool {
        self.items.iter().any(|item| item.name == candidate)
    }

    fn push(&mut self, name: String, source: &str, kind: ShelfItemKind) -> Option<u64> {
        if self.is_full() {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(ShelfItem {
            id,
            name,
            source: source.to_string(),
            kind,
        });
        Some(id)
    }
}

impl Default for ShelfModel {
    fn default() -> Self {
        Self::new(true)
    }
}

/// The last path component, keeping the extension. A trailing separator is
/// ignored, so `C:\reports\q3.pdf\` and `C:\reports\q3.pdf` name the same file.
pub fn file_display_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let name = trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|name| !name.is_empty());
    match name {
        Some(name) => name.to_string(),
        None => path.to_string(),
    }
}

/// The first non-empty line, trimmed and bounded. `None` for blank input.
pub fn text_display_name(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let label: String = line.chars().take(TEXT_LABEL_CHARS).collect();
    if label.chars().count() < line.chars().count() {
        Some(format!("{label}…"))
    } else {
        Some(label)
    }
}

/// `report.pdf`, then `report (2).pdf`, then `report (3).pdf`. An incoming name
/// that already carries a ` (n)` suffix continues that series, so a renamed
/// duplicate is not renamed twice.
pub fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, extension) = split_extension(name);
    let root = strip_number_suffix(stem);
    for n in 2u32..=u32::MAX {
        let candidate = format!("{root} ({n}){extension}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    name.to_string()
}

/// Splits at the last dot, keeping the dot on the extension. A leading dot or a
/// name with no dot has no extension.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(index) if index > 0 && index + 1 < name.len() => (&name[..index], &name[index..]),
        _ => (name, ""),
    }
}

/// `"report (2)"` -> `"report"`; anything else is returned unchanged.
fn strip_number_suffix(stem: &str) -> &str {
    let trimmed = stem.trim_end();
    let Some(rest) = trimmed.strip_suffix(')') else {
        return stem;
    };
    let Some(open) = rest.rfind(" (") else {
        return stem;
    };
    let digits = &rest[open + 2..];
    if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        &trimmed[..open]
    } else {
        stem
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(shelf: &ShelfModel) -> Vec<String> {
        shelf.items().iter().map(|item| item.name.clone()).collect()
    }

    #[test]
    fn shelf_drop_order_is_stable_and_duplicates_are_named() {
        let mut shelf = ShelfModel::new(true);
        let first = shelf.add_path("C:\\drop\\report.pdf").expect("first drop");
        let second = shelf
            .add_path("C:\\other\\report.pdf")
            .expect("second drop");
        let third = shelf.add_path("C:\\third\\report.pdf").expect("third drop");

        assert_eq!(
            names(&shelf),
            vec!["report.pdf", "report (2).pdf", "report (3).pdf"]
        );
        assert!(first < second && second < third, "ids follow drop order");

        // Removing the middle item neither renumbers nor reorders the rest.
        assert!(shelf.remove(second));
        assert_eq!(
            shelf.items().iter().map(|item| item.id).collect::<Vec<_>>(),
            vec![first, third]
        );
        assert_eq!(names(&shelf), vec!["report.pdf", "report (3).pdf"]);

        // The next duplicate reuses the freed number: drop order stays stable,
        // and the name is the lowest free one.
        let replacement = shelf.add_path("C:\\fourth\\report.pdf").expect("drop");
        assert_eq!(
            names(&shelf),
            vec!["report.pdf", "report (3).pdf", "report (2).pdf"]
        );
        assert!(shelf.items()[2].id == replacement);

        // Same path twice is two items, not one hidden duplicate.
        let repeat = shelf.add_path("C:\\fourth\\report.pdf").expect("drop");
        assert_eq!(shelf.items()[3].name, "report (4).pdf");
        assert_ne!(repeat, replacement);

        // Already-suffixed input continues the same series.
        assert_eq!(unique_name("notes (2).txt", |_| false), "notes (2).txt");
        assert_eq!(
            unique_name("notes (2).txt", |candidate| candidate == "notes (2).txt"),
            "notes (3).txt"
        );

        // Cap: ten items, then the drop is refused without touching the queue.
        while shelf.len() < MAX_SHELF_ITEMS {
            assert!(shelf.add_path("C:\\bulk\\file.txt").is_some());
        }
        assert!(shelf.is_full());
        assert_eq!(shelf.add_path("C:\\bulk\\eleven.txt"), None);
        assert_eq!(shelf.len(), MAX_SHELF_ITEMS);
    }

    #[test]
    fn shelf_snapshot_round_trips_and_respects_persist() {
        let mut shelf = ShelfModel::new(false);
        shelf.add_path("C:\\a\\one.txt");
        shelf.add_path("C:\\a\\two.txt");
        assert!(shelf.should_clear_on_exit());

        let snapshot = shelf.snapshot();
        assert!(!snapshot.persist);
        let json = serde_json::to_string(&snapshot).expect("shelf snapshot serializes");
        let restored: ShelfSnapshot = serde_json::from_str(&json).expect("snapshot parses");
        let restored = ShelfModel::restore(restored);
        assert_eq!(restored.items(), shelf.items());
        assert!(!restored.persist());
        assert_ne!(
            restored.items()[0].id,
            0,
            "restored ids are re-issued from one"
        );

        shelf.clear();
        assert!(shelf.is_empty());
    }

    #[test]
    fn text_drops_keep_one_bounded_line() {
        assert_eq!(
            text_display_name("  \n\nhello\nworld"),
            Some("hello".into())
        );
        assert_eq!(text_display_name(" \n\t "), None);

        let long = "x".repeat(TEXT_LABEL_CHARS + 5);
        let label = text_display_name(&long).expect("long text still labels");
        assert_eq!(label.chars().count(), TEXT_LABEL_CHARS + 1);
        assert!(label.ends_with('…'));

        let mut shelf = ShelfModel::new(true);
        assert!(shelf.add_text("   ").is_none());
        assert!(shelf.add_text("hello").is_some());
        assert!(shelf.add_text("hello").is_some());
        assert_eq!(names(&shelf), vec!["hello", "hello (2)"]);
    }

    #[test]
    fn display_names_handle_drive_and_unc_paths() {
        assert_eq!(file_display_name("C:\\reports\\q3.pdf"), "q3.pdf");
        assert_eq!(file_display_name("C:\\reports\\q3.pdf\\"), "q3.pdf");
        assert_eq!(file_display_name("\\\\server\\share\\a b.txt"), "a b.txt");
        assert_eq!(file_display_name("bare.txt"), "bare.txt");
        assert_eq!(split_extension(".gitignore"), (".gitignore", ""));
        assert_eq!(split_extension("archive"), ("archive", ""));
    }
}
