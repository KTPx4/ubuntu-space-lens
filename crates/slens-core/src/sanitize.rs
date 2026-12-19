//! Sanitizer for every string that comes from the system (package names,
//! descriptions, `.desktop` files, paths shown to humans or AI agents).
//!
//! Text fields are untrusted data. They may contain control characters,
//! terminal escape sequences, bidi overrides or prompt-injection attempts.
//! We strip invisible/control characters, collapse whitespace and cap length.
//! We never try to "understand" the text; consumers must treat it as data.

/// Default maximum length for free-text fields such as summaries.
pub const SUMMARY_MAX: usize = 200;
/// Default maximum length for names/ids/versions.
pub const NAME_MAX: usize = 128;
/// Default maximum length for paths.
pub const PATH_MAX: usize = 1024;

fn is_forbidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{200B}'..='\u{200F}'   // zero-width + LRM/RLM
            | '\u{202A}'..='\u{202E}' // bidi embeddings/overrides
            | '\u{2060}'..='\u{2064}' // word joiner, invisible operators
            | '\u{2066}'..='\u{2069}' // bidi isolates
            | '\u{FEFF}'              // BOM / ZWNBSP
            | '\u{FFF9}'..='\u{FFFB}' // interlinear annotations
            | '\u{E0000}'..='\u{E007F}' // tag characters (used to smuggle hidden text)
        )
}

/// Clean free text: remove control/invisible characters, collapse runs of
/// whitespace to one space, trim, and truncate to `max` characters
/// (an ellipsis is appended when truncated).
pub fn clean_text(input: &str, max: usize) -> String {
    let mut out = String::with_capacity(input.len().min(max * 4));
    let mut last_space = true;
    let mut count = 0usize;
    let mut truncated = false;
    for c in input.chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        if c != ' ' && is_forbidden(c) {
            continue;
        }
        if c == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        if count >= max {
            truncated = true;
            break;
        }
        out.push(c);
        count += 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    if truncated {
        // Keep the visible length at `max` including the ellipsis.
        out.pop();
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Clean an identifier-like value (package name, version, flatpak id).
/// Keeps only a conservative ASCII set and caps length.
pub fn clean_ident(input: &str) -> String {
    input.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-' | ':' | '@' | '~')).take(NAME_MAX).collect()
}

/// Clean a filesystem path for display: strip control characters, cap length.
pub fn clean_path(input: &str) -> String {
    input.chars().filter(|c| !is_forbidden(*c)).take(PATH_MAX).collect()
}

/// Is this a syntactically valid Debian package name (optionally with `:arch`)?
/// Policy: lowercase alphanumerics plus `+ - .`, at least 2 chars, starts with alnum.
pub fn is_valid_deb_name(name: &str) -> bool {
    let (pkg, arch) = match name.split_once(':') {
        Some((p, a)) => (p, Some(a)),
        None => (name, None),
    };
    let ok_pkg = pkg.len() >= 2
        && pkg.len() <= 128
        && pkg.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && pkg.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-' | '.'));
    let ok_arch =
        arch.is_none_or(|a| !a.is_empty() && a.len() <= 32 && a.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
    ok_pkg && ok_arch
}

/// Valid flatpak application/runtime id or ref (`id`, `id//branch`, `id/arch/branch`).
pub fn is_valid_flatpak_ref(r: &str) -> bool {
    !r.is_empty()
        && r.len() <= 255
        && r.split('/').count() <= 4
        && r.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
        && r.split('/').next().is_some_and(|id| id.contains('.') && !id.starts_with('.'))
}

/// Valid snap name: lowercase letters, digits and dashes, 1..40 chars.
pub fn is_valid_snap_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 40
        && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !n.starts_with('-')
        && !n.ends_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_controls_and_bidi() {
        let s = "Hello\u{1b}[31m red\u{202E}evil\u{200B}\nnext\tline\u{E0041}";
        assert_eq!(clean_text(s, 200), "Hello[31m redevil next line");
    }

    #[test]
    fn truncates_with_ellipsis() {
        let s = "abcdefghij";
        let t = clean_text(s, 5);
        assert_eq!(t.chars().count(), 5);
        assert!(t.ends_with('…'));
    }

    #[test]
    fn collapses_whitespace() {
        assert_eq!(clean_text("  a   b \n\n c  ", 50), "a b c");
    }

    #[test]
    fn deb_names() {
        assert!(is_valid_deb_name("cowsay"));
        assert!(is_valid_deb_name("libc6:i386"));
        assert!(is_valid_deb_name("g++-13"));
        assert!(!is_valid_deb_name("rm -rf /"));
        assert!(!is_valid_deb_name("-o"));
        assert!(!is_valid_deb_name("Foo"));
        assert!(!is_valid_deb_name("a;b"));
    }

    #[test]
    fn flatpak_and_snap_names() {
        assert!(is_valid_flatpak_ref("org.gnome.Platform//46"));
        assert!(is_valid_flatpak_ref("com.github.wwmm.easyeffects"));
        assert!(!is_valid_flatpak_ref("--system"));
        assert!(!is_valid_flatpak_ref("a b"));
        assert!(is_valid_snap_name("core20"));
        assert!(!is_valid_snap_name("--purge"));
    }
}
