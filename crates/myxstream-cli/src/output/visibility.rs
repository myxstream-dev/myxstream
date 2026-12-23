//! Whether output reaches the terminal and whether a success is
//! rendered at all. Together they give the visibility classes of the
//! commands.

/// The adjacent triples of `explicit_summary`.
const SUMMARY_TRIPLES: &[[&str; 3]] = &[
    ["deck", "device", "list"],
    ["deck", "device", "status"],
    ["deck", "device", "backup"],
    ["deck", "authoring", "init"],
    ["deck", "authoring", "show"],
    ["deck", "identify", "status"],
    ["deck", "unplaced", "list"],
    ["deck", "history", "list"],
    ["deck", "draft", "publish"],
    ["deck", "asset", "import"],
    ["deck", "icon", "list"],
    ["deck", "icon", "import"],
    ["deck", "icon", "packs"],
    ["deck", "icon", "remove"],
    ["deck", "package", "inspect"],
    ["deck", "package", "list"],
    ["deck", "profile", "export"],
    ["deck", "profile", "inspect"],
    ["deck", "profile", "import"],
];

/// `explicit_summary(argv)` on the raw tokens `argv[1:]`. It is
/// token-based, not parse-based: values and abbreviations fool it.
pub(crate) fn explicit_summary(argv: &[String]) -> bool {
    // Rules 1 and 2.
    if argv
        .iter()
        .any(|token| matches!(token.as_str(), "--json" | "diagnostics"))
    {
        return true;
    }
    // Rules 3 and 4.
    let pairs = argv.array_windows().any(|[first, second]| {
        matches!(
            (first.as_str(), second.as_str()),
            ("gui" | "bar" | "deck", "status")
                | ("profile", "list")
                | ("deck", "test")
                | ("config", "check" | "restore-backup")
        )
    });
    // Rules 5 and 6.
    let triples = argv.array_windows().any(|[first, second, third]| {
        let triple = [first.as_str(), second.as_str(), third.as_str()];
        triple == ["route", "ducking", "get"] || SUMMARY_TRIPLES.contains(&triple)
    });
    // Rule 7: a three-token slice can equal the two-element list only when
    // it is the last two tokens.
    let action = matches!(argv, [.., group, action] if group == "deck" && action == "action");
    pairs || triples || action
}

/// Parsed commands whose result is printed in both modes.
pub(crate) fn shows_report(words: &[&str]) -> bool {
    matches!(
        words,
        ["doctor"]
            | ["deck", "package", "install"]
            | ["deck", "history", "restore"]
            | ["virtual-deck", "show" | "hide" | "toggle" | "stop"]
    )
}

/// `_is_query(args)`, from the parsed command words.
pub(crate) fn is_query(words: &[&str]) -> bool {
    match words {
        // The `status` group; any parse whose `op` is `list`; `settings get`.
        ["status"]
        | [_, "list"]
        | ["settings", "get"]
        | ["channel", "effects", "list"]
        | ["route", "ducking", "get"] => true,
        ["deck", tail @ ..] => is_deck_query(tail),
        _ => false,
    }
}

fn is_deck_query(tail: &[&str]) -> bool {
    // Authoring summaries included; `deck package` is every op but
    // `install`.
    matches!(
        tail,
        ["status" | "action" | "test"]
            | ["identify", "status"]
            | ["profile", "list" | "export" | "inspect" | "import"]
            | ["device", "list" | "status" | "backup", ..]
            | ["device", "virtual", "list"]
            | ["device", "screensaver", "show"]
            | ["authoring", "init" | "show"]
            | ["context", "show"]
            | ["draft", "publish"]
            | ["asset", "import"]
            | ["icon", "list" | "import" | "packs" | "remove"]
            | ["unplaced" | "history", "list"]
    ) || matches!(tail, ["package", op, ..] if *op != "install")
}

#[cfg(test)]
mod tests;
