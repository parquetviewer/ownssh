//! "Keep both" naming, in the one place both sides can use it.
//!
//! `is_taken` is whatever the destination knows: a disk check locally, a listing
//! on a server. Files gain the number before the extension, directories keep
//! their whole name — `my.backup` must not turn into `my (2).backup`.

pub fn next_free_name(name: &str, is_directory: bool, is_taken: impl Fn(&str) -> bool) -> String {
    if !is_taken(name) {
        return name.to_string();
    }

    let dot = if is_directory { None } else { name.rfind('.') };
    // A leading dot is the whole name of a hidden file, not an extension
    let (stem, ext) = match dot {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };

    for i in 2..1000 {
        let candidate = format!("{stem} ({i}){ext}");
        if !is_taken(&candidate) {
            return candidate;
        }
    }
    format!("{stem} ({}){ext}", crate::types::now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn taken(names: &[&str]) -> impl Fn(&str) -> bool {
        let set: HashSet<String> = names.iter().map(|s| s.to_string()).collect();
        move |n| set.contains(n)
    }

    #[test]
    fn free_name_is_kept() {
        assert_eq!(next_free_name("a.txt", false, taken(&[])), "a.txt");
    }

    #[test]
    fn files_gain_the_number_before_the_extension() {
        assert_eq!(next_free_name("report.txt", false, taken(&["report.txt"])), "report (2).txt");
        assert_eq!(
            next_free_name("report.txt", false, taken(&["report.txt", "report (2).txt"])),
            "report (3).txt"
        );
    }

    #[test]
    fn directories_keep_their_whole_name() {
        assert_eq!(next_free_name("my.backup", true, taken(&["my.backup"])), "my.backup (2)");
    }

    #[test]
    fn hidden_files_have_no_extension() {
        assert_eq!(next_free_name(".bashrc", false, taken(&[".bashrc"])), ".bashrc (2)");
    }
}
