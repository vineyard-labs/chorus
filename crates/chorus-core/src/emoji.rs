//! Server-wide custom emoji names (D-054). Pure checks shared by the server and clients.

/// The longest `:name:` (bytes, all ASCII).
pub const MAX_LEN: usize = 32;

fn name_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'
}

/// The user-facing `:name:` token: 2–32 lowercase ASCII letters, digits or underscores.
pub fn valid_name(name: &str) -> bool {
    (2..=MAX_LEN).contains(&name.len()) && name.bytes().all(name_byte)
}

/// D-485: the name a restored emoji takes when a live one holds `base`: the first `base_2`,
/// `base_3`, … that `taken` does not claim. The base is trimmed so the result stays a
/// [`valid_name`] (at most [`MAX_LEN`]). `base` is a stored, validated name; anything else in it
/// is dropped, so the loop always ends (the set `taken` holds is finite).
pub fn suffixed(base: &str, taken: impl Fn(&str) -> bool) -> String {
    let base: String = base.bytes().filter(|b| name_byte(*b)).map(char::from).collect();
    (2u64..)
        .map(|k| {
            let suffix = format!("_{k}");
            let keep = base.len().min(MAX_LEN - suffix.len());
            format!("{}{suffix}", &base[..keep])
        })
        .find(|name| valid_name(name) && !taken(name))
        .expect("an unbounded range has a free name")
}

/// May `id` claim `name` among projected emoji rows? Retired names can be reused.
pub fn name_available<'a>(name: &str, id: &str, rows: impl IntoIterator<Item = (&'a str, &'a str, bool)>) -> bool {
    valid_name(name)
        && rows.into_iter().all(|(other_id, other_name, deleted)| deleted || other_id == id || other_name != name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_among_live_emoji_and_retired_names_can_be_reused() {
        assert!(valid_name("ka_wave"));
        for invalid in ["k", "A_wave", "two-words", "emoji!"] {
            assert!(!valid_name(invalid));
        }
        assert!(!valid_name(&"x".repeat(33)));
        assert!(!name_available("ka_wave", "new", [("old", "ka_wave", false)]));
        assert!(name_available("ka_wave", "old", [("old", "ka_wave", false)]));
        assert!(name_available("ka_wave", "new", [("old", "ka_wave", true)]));
    }

    /// D-485: a restored emoji whose name a live one holds takes the first free `name_2`, `name_3`, …
    #[test]
    fn a_restored_collision_takes_the_first_free_suffix() {
        let taken = |names: &'static [&'static str]| move |n: &str| names.contains(&n);
        assert_eq!(suffixed("tada", taken(&["tada"])), "tada_2");
        assert_eq!(suffixed("tada", taken(&["tada", "tada_2"])), "tada_3");
        // a free `_3` is not skipped because `_2` is free too: the first free one wins
        assert_eq!(suffixed("tada", taken(&["tada", "tada_3"])), "tada_2");
    }

    /// D-485: the suffix keeps the result a valid name, trimming the base when it would be too long.
    #[test]
    fn the_suffix_trims_the_base_at_the_length_limit() {
        let base = "a".repeat(MAX_LEN);
        let two = suffixed(&base, |n| n == base);
        assert_eq!(two, format!("{}_2", "a".repeat(MAX_LEN - 2)));
        assert!(valid_name(&two));
        let three = suffixed(&base, |n| n == base || n == two);
        assert_eq!(three, format!("{}_3", "a".repeat(MAX_LEN - 2)));
        // a two-digit suffix trims one more
        let mut held: Vec<String> = vec![base.clone()];
        held.extend((2..10).map(|k| format!("{}_{k}", "a".repeat(MAX_LEN - 2))));
        let ten = suffixed(&base, |n| held.iter().any(|h| h == n));
        assert_eq!(ten, format!("{}_10", "a".repeat(MAX_LEN - 3)));
        assert!(valid_name(&ten));
        // a short base is kept whole
        assert_eq!(suffixed("ab", |n| n == "ab"), "ab_2");
    }
}
