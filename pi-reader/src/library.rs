//! The library is plain folders on the SD card's FAT partition, the one a computer
//! can open: library/<Library name>/<book>.pdf. Each folder is one library. The
//! reader only ever reads from it.

use std::fs;
use std::path::{Path, PathBuf};

pub struct Book {
    pub name: String,
    pub size: u64,
}

/// A visible, ordinary name. Skips hidden files such as macOS's "._book.pdf" copies.
fn usable(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.chars().any(|c| c == '/' || c.is_control())
}

/// The folder of a library. The empty name stands for PDFs dropped straight into
/// the library root instead of into a folder.
pub fn library_dir(root: &Path, library: &str) -> PathBuf {
    if library.is_empty() {
        root.to_path_buf()
    } else {
        root.join(library)
    }
}

pub fn book_path(root: &Path, library: &str, book: &str) -> PathBuf {
    library_dir(root, library).join(book)
}

pub fn list_libraries(root: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if usable(name) && entry.path().is_dir() {
                    names.push(name.to_owned());
                }
            }
        }
    }
    names.sort_by_key(|name| name.to_lowercase());
    names
}

/// The PDFs in one library, or None if its folder is gone.
pub fn list_books(root: &Path, library: &str) -> Option<Vec<Book>> {
    let mut books = Vec::new();
    for entry in fs::read_dir(library_dir(root, library)).ok()?.flatten() {
        if let Some(name) = entry.file_name().to_str() {
            let is_pdf = name.to_ascii_lowercase().ends_with(".pdf");
            if usable(name) && is_pdf && entry.path().is_file() {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                books.push(Book { name: name.to_owned(), size });
            }
        }
    }
    books.sort_by_key(|book| book.name.to_lowercase());
    Some(books)
}
