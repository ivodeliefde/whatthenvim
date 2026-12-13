use rusqlite::{params, Connection};
use serde::Serialize;
use std::env;
use std::path::PathBuf;

#[derive(Serialize, Debug, PartialEq)]
struct Hit {
    question: String,
    answer: String,
    commands: Vec<String>,
    score: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    source: String,
}

fn db_path() -> PathBuf {
    if let Ok(p) = env::var("WHATTHE_DB") {
        return PathBuf::from(p);
    }
    if let Ok(home) = env::var("HOME") {
        let mut p = PathBuf::from(home);
        p.push(".local/share/nvim/whatthe.db");
        return p;
    }
    PathBuf::from("whatthe.db")
}

fn ensure_db(conn: &Connection, docdir: Option<&str>) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS qa (
            id INTEGER PRIMARY KEY,
            question TEXT NOT NULL,
            answer TEXT NOT NULL,
            commands TEXT NOT NULL,
            tags TEXT NOT NULL DEFAULT '',
            source TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        DROP INDEX IF EXISTS idx_qa_question;"
    )?;
    let _ = conn.execute("ALTER TABLE qa ADD COLUMN source TEXT NOT NULL DEFAULT ''", []);

    let meta = |key: &str| -> String {
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .unwrap_or_default()
    };
    let dir = find_docdir(docdir);
    // bump the prefix when the seeded content changes so existing databases reseed
    let cur = dir.as_ref().map(|d| (d.to_string_lossy().to_string(), format!("v3 {}", doc_mtime(d))));
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM qa", [], |r| r.get(0))?;
    // Without docs we keep whatever is stored; only reseed when the docs actually changed.
    let docs_changed = cur
        .as_ref()
        .is_some_and(|(d, m)| *d != meta("docdir") || *m != meta("docmtime"));
    if count == 0 || docs_changed {
        let tx = conn.unchecked_transaction()?;
        tx.execute("DELETE FROM qa", [])?;
        let n = dir.as_deref().map_or(0, |d| seed_from_docs(&tx, d));
        if n == 0 {
            seed_fallback(&tx)?;
        }
        seed_extras(&tx)?;
        if let Some((d, m)) = cur {
            tx.execute("INSERT OR REPLACE INTO meta VALUES ('docdir', ?1), ('docmtime', ?2)", params![d, m])?;
        }
        tx.commit()?;
        ensure_fts(conn, true);
    } else {
        ensure_fts(conn, false);
    }
    Ok(())
}

fn doc_mtime(dir: &std::path::Path) -> String {
    // usr_01.txt is always present and changes whenever nvim's runtime docs are updated
    std::fs::metadata(dir.join("usr_01.txt"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().to_string())
        .unwrap_or_default()
}

fn ensure_fts(conn: &Connection, force: bool) {
    // FTS5 index over the qa content for better ranking; rebuilt after every reseed.
    let created = conn.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS qa_fts USING fts5(
            question, answer, tags, commands, source, content='qa', content_rowid='id'
        );"
    ).is_ok();
    if !created { return; }
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM qa_fts", [], |r| r.get(0)).unwrap_or(0);
    let total: i64 = conn.query_row("SELECT COUNT(*) FROM qa", [], |r| r.get(0)).unwrap_or(0);
    if force || n != total {
        let _ = conn.execute_batch("INSERT INTO qa_fts(qa_fts) VALUES('rebuild');");
    }
}

fn find_docdir(explicit: Option<&str>) -> Option<PathBuf> {
    if let Some(d) = explicit {
        let p = PathBuf::from(d);
        if p.is_dir() { return Some(p); }
    }
    if let Ok(d) = env::var("WHATTHE_DOCDIR") {
        let p = PathBuf::from(d);
        if p.is_dir() { return Some(p); }
    }
    // ask the user's nvim where its runtime docs live
    if let Ok(out) = std::process::Command::new("nvim")
        .args([
            "--clean",
            "--headless",
            "+lua io.stdout:write(vim.api.nvim_get_runtime_file('doc/usr_01.txt', false)[1] or '')",
            "+qa",
        ])
        .output()
    {
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !p.is_empty()
            && let Some(parent) = PathBuf::from(&p).parent()
            && parent.is_dir()
        {
            return Some(parent.to_path_buf());
        }
    }
    // static common paths
    for base in ["/usr/share/nvim/runtime/doc", "/usr/local/share/nvim/runtime/doc"] {
        let p = PathBuf::from(base);
        if p.join("usr_01.txt").is_file() { return Some(p); }
    }
    None
}

fn seed_from_docs(conn: &Connection, dir: &std::path::Path) -> usize {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("usr_") && n.ends_with("txt"))
                .unwrap_or(false)
        })
        .collect();
    files.sort();
    let mut total = 0usize;
    let mut stmt = match conn.prepare("INSERT INTO qa(question, answer, commands, tags, source) VALUES (?1, ?2, ?3, ?4, ?5)") {
        Ok(s) => s,
        Err(_) => return 0,
    };
    for f in files {
        let text = match std::fs::read_to_string(&f) { Ok(t) => t, Err(_) => continue };
        let fname = f.file_name().and_then(|n| n.to_str()).unwrap_or("usr");
        let (title, sections) = parse_usr_manual(&text, fname);
        for sec in sections {
            let question = if title.is_empty() { sec.heading.clone() } else { format!("{} - {}", title, sec.heading) };
            let commands = extract_commands(&sec.body);
            let tags = format!("{} {}", fname.replace(".txt",""), title.to_lowercase());
            let ans = truncate(&sec.body, 700);
            let src = format!("{} {}", fname, sec.tag);
            if stmt.execute(params![question, ans, serde_json::to_string(&commands).unwrap_or("[]".into()), tags, src]).is_ok() {
                total += 1;
            }
        }
    }
    total
}

struct Section { heading: String, body: String, tag: String }

fn parse_usr_manual(text: &str, fname: &str) -> (String, Vec<Section>) {
    let lines: Vec<&str> = text.lines().collect();
    // title: first non-empty, non-* line after header noise
    let mut title = String::new();
    for l in &lines {
        let t = l.trim();
        if t.is_empty() || t.starts_with('*') || t.starts_with('=') || t.starts_with("VIM USER MANUAL") || t.starts_with("NVIM") { continue; }
        // skip "by Bram" and toc-ish
        if t.to_lowercase().starts_with("by ") { continue; }
        title = t.trim().to_string();
        break;
    }
    if title.is_empty() { title = fname.replace(".txt",""); }

    let mut sections: Vec<Section> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        // section heading like: *03.1*	Word movement  OR *03.1*  Word movement
        if let Some((tag, heading)) = parse_section_heading(line) {
            // collect body until next section heading or EOF
            let mut body_lines: Vec<&str> = Vec::new();
            i += 1;
            // skip underline/blank lines immediately after heading
            while i < lines.len() {
                let t = lines[i].trim();
                if t.is_empty() || t.chars().all(|c| c == '=') { i += 1; continue; }
                break;
            }
            while i < lines.len() {
                if parse_section_heading(lines[i]).is_some() { break; }
                // stop at next chapter marker line starting with === followed by a new *NN? not reliable; rely on heading
                // also stop before "Next chapter:" / "Previous chapter:" / "Copyright" nav blocks at file end
                let t = lines[i].trim();
                if t.starts_with("Next chapter:") || t.starts_with("Previous chapter:") || t.starts_with("Table of contents:") {
                    i += 1; continue;
                }
                body_lines.push(lines[i]);
                i += 1;
            }
            // trim trailing blanks / separators
            while body_lines.last().map(|l| { let t=l.trim(); t.is_empty() || t.chars().all(|c| c=='=') }).unwrap_or(false) {
                body_lines.pop();
            }
            let body = clean_body(&body_lines.join("\n"));
            if !body.is_empty() {
                sections.push(Section { heading, body, tag });
            }
            continue;
        }
        i += 1;
    }

    // fallback: if no *NN.N* sections found, treat whole file as one section
    if sections.is_empty() {
        let body = clean_body(text);
        let body = truncate(&body, 1200);
        sections.push(Section { heading: title.clone(), body, tag: fname.to_string() });
    }
    (title, sections)
}

fn parse_section_heading(line: &str) -> Option<(String, String)> {
    // matches: *03.1*	Word movement  or *03.1*  Word movement
    let t = line.trim_end();
    if !t.starts_with('*') { return None; }
    let rest = &t[1..];
    let end = rest.find('*')?;
    let tag = &rest[..end];
    // tag should look like 03.1 or 02.8 or 12.1 etc (digits.digits)
    let mut parts = tag.split('.');
    let a = parts.next().unwrap_or("");
    let b = parts.next().unwrap_or("");
    if a.is_empty() || b.is_empty() || parts.next().is_some() { return None; }
    if !a.chars().all(|c| c.is_ascii_digit()) || !b.chars().all(|c| c.is_ascii_digit()) { return None; }
    // drop trailing help tags: "Substitution\t\t*find-replace*" -> "Substitution"
    let after = &rest[end + 1..];
    let heading = after[..after.find('*').unwrap_or(after.len())].trim().to_string();
    if heading.is_empty() { return None; }
    Some((tag.to_string(), heading))
}

fn clean_body(s: &str) -> String {
    // remove vim help markup artifacts lightly and collapse excess blank lines
    let mut out: Vec<String> = Vec::new();
    let mut blank = 0;
    for line in s.lines() {
        // skip separator-only lines
        let t = line.trim_end();
        if t.trim().chars().all(|c| c == '=') && !t.trim().is_empty() { continue; }
        // drop pure tag lines like *foo* at start of line alone
        if t.trim_start().starts_with('*') && t.trim_end().ends_with('*') && !t.contains(' ') { continue; }
        if t.trim().is_empty() { blank += 1; if blank > 1 { continue; } out.push(String::new()); continue; }
        blank = 0;
        // strip inline *tag* markers a bit: keep content
        out.push(t.to_string());
    }
    out.join("\n").trim().to_string()
}

fn extract_commands(body: &str) -> Vec<String> {
    let mut cmds: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut push = |c: String| {
        let c = c.trim().to_string();
        if c.is_empty() || c.len() > 40 { return; }
        if seen.insert(c.clone()) { cmds.push(c); }
    };
    // quoted commands like "w", "3w", "G", ":wq", "<C-r>"
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"'
            && let Some(end) = body[i + 1..].find('"')
        {
            let token = &body[i + 1..i + 1 + end];
            if looks_like_command(token) { push(token.to_string()); }
            i = i + 1 + end + 1;
            continue;
        }
        i += 1;
    }
    // :ex commands on their own
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with(':') {
            let cmd: String = t.chars().take_while(|c| !c.is_whitespace()).collect();
            if cmd.len() >= 2 && cmd.len() <= 30 { push(cmd); }
        }
    }
    cmds.truncate(12);
    cmds
}

fn looks_like_command(s: &str) -> bool {
    if s.is_empty() || s.len() > 30 { return false; }
    if s.contains(' ') {
        return s.starts_with(':') && s.len() < 25;
    }
    // Ex commands: ":wq", ":q!", ":%s/a/b/g"
    if let Some(rest) = s.strip_prefix(':') {
        return rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '%');
    }
    // key notation, possibly followed by keys: "<C-r>", "<C-w>v"
    if s.starts_with('<') && s.contains('>') {
        return s.len() > 2;
    }
    if s.chars().all(|c| c.is_ascii_digit()) || s.starts_with('-') || s.contains("//") {
        return false;
    }
    let first = s.chars().next().unwrap_or(' ');
    if s.len() > 2 && s.chars().all(|c| c == first) && !first.is_ascii_alphabetic() {
        return false; // "====", "----"
    }
    if matches!(s, "to" | "me" | "of" | "on" | "in" | "is" | "it" | "at" | "an" | "as" | "be" | "by" | "or" | "no" | "so" | "up" | "we" | "if") {
        return false;
    }
    // optional count, then a few keys: "3w", "dd", "gU", "ciw"
    let keys = s.trim_start_matches(|c: char| c.is_ascii_digit());
    if keys.is_empty() || keys.len() > 4 { return false; }
    if keys.len() >= 3 && keys.chars().all(|c| c.is_ascii_lowercase()) {
        return "dcyvgz".contains(keys.chars().next().unwrap_or(' '));
    }
    !keys.chars().any(|c| c.is_ascii_digit())
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max { return s.to_string(); }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) { end -= 1; }
    format!("{}...", &s[..end])
}

fn seed_fallback(conn: &Connection) -> rusqlite::Result<()> {
    // minimal fallback when no docs found
    let items: Vec<(&str, &str, &str, &str)> = vec![
        ("how do i quit vim / exit neovim", "Quit current window. Use force-quit to discard changes.", r##" [":q", ":qa", ":q!", ":wq", ":xa"] "##, "quit exit close leave"),
        ("how do i save a file", "Write buffer to disk.", r##" [":w", ":wa", ":wq"] "##, "save write"),
        ("how do i search and replace", "Substitute over range. % means whole file, g means all on line.", r##" [":%s/old/new/g", ":%s/old/new/gc"] "##, "replace substitute search"),
    ];
    let mut stmt = conn.prepare("INSERT INTO qa(question, answer, commands, tags, source) VALUES (?1, ?2, ?3, ?4, 'fallback')")?;
    for (q, a, c, t) in items { stmt.execute(params![q, a, c.trim(), t])?; }
    Ok(())
}

// Common tasks the user manual doesn't cover (LSP, commenting). Source ends in a help tag.
fn seed_extras(conn: &Connection) -> rusqlite::Result<()> {
    let lsp = "lsp.txt lsp-defaults";
    let items: Vec<(&str, &str, &str, &str, &str)> = vec![
        ("Go to definition", "Jump to where the symbol under the cursor is defined (needs a language server).", r##"["<C-]>", ":lua vim.lsp.buf.definition()"]"##, "jump definition declaration lsp", lsp),
        ("Rename a symbol", "Rename the symbol under the cursor across the project.", r##"["grn"]"##, "rename symbol variable refactor lsp", lsp),
        ("Find references", "List all references to the symbol under the cursor.", r##"["grr"]"##, "references usages find lsp", lsp),
        ("Go to implementation", "Jump to the implementation of the symbol under the cursor.", r##"["gri"]"##, "implementation jump lsp", lsp),
        ("Code action", "Show code actions (quick fixes) for the cursor position.", r##"["gra"]"##, "code action quickfix fix lsp", lsp),
        ("Show documentation", "Show hover documentation for the symbol under the cursor.", r##"["K"]"##, "hover documentation docs signature lsp", lsp),
        ("Show diagnostics", "Show the diagnostic under the cursor, or jump to the next/previous one.", r##"["<C-w>d", "]d", "[d"]"##, "diagnostics errors warnings lsp", lsp),
        ("Comment lines", "Toggle comment on the current line, or on a selection in Visual mode.", r##"["gcc", "gc"]"##, "comment uncomment toggle", "various.txt commenting"),
    ];
    let mut stmt = conn.prepare("INSERT INTO qa(question, answer, commands, tags, source) VALUES (?1, ?2, ?3, ?4, ?5)")?;
    for (q, a, c, t, s) in items { stmt.execute(params![q, a, c, t, s])?; }
    Ok(())
}

fn tokenize(s: &str) -> Vec<String> {
    let stop = ["how", "do", "the", "in", "to", "is", "my", "me", "of", "and", "or", "can", "what", "i", "a"];
    let mut toks: Vec<String> = s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '/')
        .filter(|w| w.len() > 1 && !stop.contains(w))
        .map(|w| w.to_string())
        .collect();
    // "new tab" means a tab page; plain "tab" otherwise ranks the <Tab>/indent sections first
    let page_verbs = ["new", "open", "close", "next", "previous", "switch", "move", "goto", "go"];
    if toks.iter().any(|t| page_verbs.contains(&t.as_str())) {
        for t in toks.iter_mut() {
            if t == "tab" || t == "tabs" { *t = "tabpage".to_string(); }
        }
    }
    toks
}

fn token_forms(tok: &str) -> Vec<String> {
    let mut v = vec![tok.to_string()];
    if tok.ends_with('s') && tok.len() > 3 { v.push(tok[..tok.len()-1].to_string()); }
    if tok.ends_with("ing") && tok.len() > 5 {
        let base = &tok[..tok.len()-3];
        v.push(base.to_string());
        let b = base.as_bytes();
        if b.len() >= 2 && b[b.len()-1] == b[b.len()-2] { v.push(base[..base.len()-1].to_string()); }
        v.push(format!("{}e", base));
    }
    if tok.ends_with("ed") && tok.len() > 4 {
        let base = &tok[..tok.len()-2];
        v.push(base.to_string());
        let b = base.as_bytes();
        if b.len() >= 2 && b[b.len()-1] == b[b.len()-2] { v.push(base[..base.len()-1].to_string()); }
    }
    v
}

fn synonyms(tok: &str) -> &'static [&'static str] {
    match tok {
        "quit" | "exit" | "leave" | "close" => &["quit", "exit", "close", "leave"],
        "save" | "write" => &["save", "write"],
        "search" | "find" | "lookup" | "locate" => &["search", "find", "pattern"],
        "replace" | "substitute" | "swap" => &["replace", "substitute", "change"],
        "delete" | "remove" | "kill" => &["delete", "remove", "kill"],
        "copy" | "yank" => &["copy", "yank"],
        "paste" | "put" => &["paste", "put"],
        "undo" | "revert" => &["undo", "revert"],
        "redo" => &["redo", "repeat"],
        "line" | "lines" => &["line", "lines"],
        "word" | "words" => &["word", "words"],
        "window" | "windows" | "split" | "splits" => &["window", "split"],
        "buffer" | "buffers" => &["buffer", "buffers"],
        "tab" | "tabs" => &["tab", "tabs"],
        "jump" | "goto" | "go" => &["jump", "go", "goto"],
        "file" | "files" | "open" => &["file", "open", "edit"],
        "help" | "manual" | "docs" => &["help", "manual"],
        "indent" | "indentation" => &["indent", "shift"],
        "comment" => &["comment"],
        "format" | "reformat" => &["format", "indent"],
        "fold" | "folding" => &["fold", "folding"],
        "macro" | "macros" | "record" => &["macro", "record"],
        "mark" | "marks" | "bookmark" => &["mark", "marks"],
        "motion" | "move" | "movement" => &["move", "motion", "word"],
        "scroll" | "scrolling" => &["scroll", "scrolling"],
        "visual" | "select" | "selection" => &["visual", "select"],
        _ => &[],
    }
}

fn expand_tokens(tokens: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut push = |s: String| { if !s.is_empty() && seen.insert(s.clone()) { out.push(s); } };
    for t in tokens {
        for form in token_forms(t) {
            push(form.clone());
            for syn in synonyms(&form) { push((*syn).to_string()); }
        }
        for syn in synonyms(t) { push((*syn).to_string()); }
    }
    out
}

fn fts_query(query: &str) -> Option<String> {
    let toks = tokenize(query);
    if toks.is_empty() { return None; }
    let expanded = expand_tokens(&toks);
    let mut parts: Vec<String> = Vec::new();
    for t in &expanded {
        let esc = t.replace('"', "");
        if esc.is_empty() { continue; }
        parts.push(format!("\"{}\"*", esc));
    }
    // fuzzy: for longer tokens also try a prefix-truncated form to catch typos
    for t in &toks {
        if t.len() >= 5 {
            let esc = t[..t.len()-1].replace('"', "");
            if !esc.is_empty() { parts.push(format!("\"{}\"*", esc)); }
        }
    }
    if parts.is_empty() { None } else { Some(parts.join(" OR ")) }
}

fn edit_distance(a: &str, b: &str) -> usize {
    // small Levenshtein for fuzzy matching (short query tokens)
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() { return b.len(); }
    if b.is_empty() { return a.len(); }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur: Vec<usize> = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn fuzzy_match(tok: &str, hay: &str) -> bool {
    if tok.len() < 4 { return false; }
    let maxd = if tok.len() >= 7 { 2 } else { 1 };
    for word in hay.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if word.len() < 3 { continue; }
        // cheap length guard
        let dl = (word.len() as isize - tok.len() as isize).unsigned_abs();
        if dl > maxd { continue; }
        if edit_distance(tok, word) <= maxd { return true; }
    }
    false
}

fn search(conn: &Connection, query: &str, limit: usize) -> rusqlite::Result<Vec<Hit>> {
    // Try FTS5 first; if score is weak, merge in fuzzy scan for typo tolerance.
    let mut fts_hits = search_fts(conn, query, limit).unwrap_or_default();
    
    // If FTS found nothing or top result has weak score (<100), also run fuzzy scan
    let needs_fuzzy = fts_hits.is_empty() || (fts_hits.first().map(|h| h.score).unwrap_or(0) < 100);
    
    if !needs_fuzzy {
        return Ok(fts_hits);
    }
    
    let scan_hits = search_scan(conn, query, limit)?;
    
    // Merge scan results, keeping FTS deduped
    let mut seen: std::collections::HashSet<String> = fts_hits.iter().map(|h| h.question.clone()).collect();
    for hit in scan_hits {
        if seen.insert(hit.question.clone()) {
            fts_hits.push(hit);
        }
    }
    
    fts_hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    fts_hits.truncate(limit);
    Ok(fts_hits)
}

// Small rules-based answers for "close/quit this" in the UI the user is currently in.
// The manual DB has no dashboard/explorer/terminal sections, so search can't cover these.
fn context_hint(context: &str, query: &str) -> Option<Hit> {
    let expanded = expand_tokens(&tokenize(query));
    let has = |words: &[&str]| expanded.iter().any(|t| words.contains(&t.as_str()));
    let closing = has(&["quit", "exit", "close", "leave", "bye", "wq"]);
    let leaving = closing || has(&["escape", "esc", "stop", "normal"]);
    // mode questions go first: "exit insert mode" is about <Esc>, not :wq
    let mode: Option<(&str, &str, Vec<&str>)> = if has(&["insert"]) && leaving {
        Some(("Leave insert mode", "Press <Esc> (or <C-[>) to go back to Normal mode.", vec!["<Esc>", "<C-[>"]))
    } else if has(&["visual", "selection"]) {
        if has(&["copy", "yank"]) {
            Some(("Copy the selection", "In Visual mode, press y to yank the selection.", vec!["y"]))
        } else if has(&["delete", "remove", "cut"]) {
            Some(("Delete the selection", "In Visual mode, press d to delete the selection.", vec!["d"]))
        } else if has(&["indent", "unindent", "outdent"]) {
            Some(("Indent the selection", "In Visual mode, press > to indent or < to unindent.", vec![">", "<"]))
        } else if leaving {
            Some(("Leave visual mode", "Press <Esc> to go back to Normal mode.", vec!["<Esc>"]))
        } else {
            None
        }
    } else if context == "terminal" && has(&["normal", "escape", "esc", "scroll"]) {
        Some(("Leave terminal mode", "Press <C-\\><C-n> to go to Normal mode, then scroll or copy as usual.", vec!["<C-\\><C-n>"]))
    } else {
        None
    };
    if let Some((question, answer, commands)) = mode {
        return Some(Hit {
            question: question.to_string(),
            answer: answer.to_string(),
            commands: commands.iter().map(|s| s.to_string()).collect(),
            score: 1000,
            source: "context".to_string(),
        });
    }
    if !closing { return None; }
    // don't override an explicit target, e.g. "close the window" or "quit vim"
    if expanded.iter().any(|t| matches!(t.as_str(), "window" | "split" | "tab" | "tabpage" | "file" | "panel" | "terminal" | "other" | "vim" | "neovim" | "editor" | "all")) {
        return None;
    }
    let (question, answer, commands): (&str, &str, Vec<&str>) = match context {
        "dashboard" => ("Close the dashboard", "You're on the dashboard: press q to close it.", vec!["q"]),
        "explorer" => ("Close the file explorer", "You're in the explorer: press q to close it.", vec!["q"]),
        "help" => ("Close help", "Close the help window with :q.", vec![":q"]),
        "terminal" => ("Close the terminal", "Leave terminal mode with <C-\\><C-n>, then close with :q.", vec!["<C-\\><C-n>", ":q"]),
        "prompt" => ("Close the picker", "Cancel this picker/prompt with <Esc>.", vec!["<Esc>"]),
        "quickfix" => ("Close the quickfix list", "Close the quickfix window with :cclose.", vec![":cclose"]),
        "buffer" => ("Close the buffer", "Save and quit with :wq, quit with :q, or close just this buffer with :bd.", vec![":wq", ":q", ":bd"]),
        _ => return None,
    };
    Some(Hit {
        question: question.to_string(),
        answer: answer.to_string(),
        commands: commands.iter().map(|s| s.to_string()).collect(),
        score: 1000,
        source: "context".to_string(),
    })
}

fn search_fts(conn: &Connection, query: &str, limit: usize) -> Option<Vec<Hit>> {
    let q = fts_query(query)?;
    let mut stmt = conn.prepare(
        "SELECT qa.question, qa.answer, qa.commands, qa.tags, qa.source, bm25(qa_fts, 5.0, 1.0, 3.0, 2.0, 1.0) AS rank
         FROM qa_fts JOIN qa ON qa.id = qa_fts.rowid
         WHERE qa_fts MATCH ?1
         ORDER BY rank
         LIMIT ?2"
    ).ok()?;
    let rows = stmt.query_map(params![q, limit as i64], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, f64>(5).unwrap_or(0.0),
        ))
    }).ok()?;
    let mut hits: Vec<Hit> = Vec::new();
    for row in rows.flatten() {
        let (question, answer, commands_json, _tags, source, rank) = row;
        let commands: Vec<String> = serde_json::from_str(&commands_json).unwrap_or_default();
        // bm25 returns smaller (more negative) = better; invert for display score
        let score = (-rank * 100.0) as i64;
        hits.push(Hit { question, answer, commands, score, source });
    }
    Some(hits)
}

fn search_scan(conn: &Connection, query: &str, limit: usize) -> rusqlite::Result<Vec<Hit>> {
    let tokens = tokenize(query);
    let expanded = expand_tokens(&tokens);
    let mut stmt = conn.prepare("SELECT question, answer, commands, tags, source FROM qa")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    let mut hits: Vec<Hit> = Vec::new();
    for row in rows {
        let (question, answer, commands_json, tags, source) = row?;
        let hay_q = question.to_lowercase();
        let hay_t = tags.to_lowercase();
        let hay_a = answer.to_lowercase();
        let mut score: i64 = 0;
        let ql = query.to_lowercase();
        if !ql.trim().is_empty() && hay_q.contains(ql.trim()) {
            score += 20;
        }
        // exact/prefix token & synonym matches
        for tok in &expanded {
            let mut matched_q = false;
            let mut matched_t = false;
            let mut matched_a = false;
            for form in token_forms(tok) {
                if !matched_q && hay_q.contains(&form) { matched_q = true; score += 5; }
                if !matched_t && hay_t.contains(&form) { matched_t = true; score += 4; }
                if !matched_a && hay_a.contains(&form) { matched_a = true; score += 1; }
            }
        }
        // fuzzy match on original tokens (typo tolerance)
        for tok in &tokens {
            if fuzzy_match(tok, &hay_q) { score += 3; }
            else if fuzzy_match(tok, &hay_t) { score += 2; }
            else if fuzzy_match(tok, &hay_a) { score += 1; }
        }
        // also try fuzzy of stemmed forms
        for tok in &tokens {
            for form in token_forms(tok) {
                if form == *tok { continue; }
                if fuzzy_match(&form, &hay_q) { score += 2; }
            }
        }
        if score > 0 {
            let commands: Vec<String> = serde_json::from_str(&commands_json).unwrap_or_default();
            hits.push(Hit { question, answer, commands, score, source });
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.question.cmp(&b.question)));
    hits.truncate(limit);
    Ok(hits)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    // Usage: whatthe [--db PATH] [--docdir PATH] [--limit N] [--context NAME] <query...>
    //        whatthe --list   (dump all, for debugging)
    let mut db = db_path();
    let mut limit: usize = 8;
    let mut list = false;
    let mut docdir: Option<String> = None;
    let mut context = String::from("general");
    let mut qparts: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => { i += 1; if i < args.len() { db = PathBuf::from(&args[i]); } }
            "--docdir" => { i += 1; if i < args.len() { docdir = Some(args[i].clone()); } }
            "--limit" => { i += 1; if i < args.len() { limit = args[i].parse().unwrap_or(8); } }
            "--context" => { i += 1; if i < args.len() { context = args[i].clone(); } }
            "--list" => { list = true; }
            "--help" | "-h" => {
                print!("{}", serde_json::json!({"ok":true,"usage":"whatthe [--db PATH] [--docdir PATH] [--limit N] [--context NAME] <question>"}));
                return;
            }
            s => qparts.push(s.to_string()),
        }
        i += 1;
    }
    if let Some(parent) = db.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let conn = match Connection::open(&db) {
        Ok(c) => c,
        Err(e) => { print!("{{\"ok\":false,\"error\":{}}}", json_str(&e.to_string())); return; }
    };
    if let Err(e) = ensure_db(&conn, docdir.as_deref()) {
        print!("{{\"ok\":false,\"error\":{}}}", json_str(&e.to_string())); return;
    }
    let query = if list { String::new() } else { qparts.join(" ") };
    if !list && query.trim().is_empty() {
        print!("{{\"ok\":false,\"error\":\"empty query\"}}");
        return;
    }
    let mut hits = if list {
        // return all
        match search_all(&conn) {
            Ok(h) => h,
            Err(e) => { print!("{{\"ok\":false,\"error\":{}}}", json_str(&e.to_string())); return; }
        }
    } else {
        match search(&conn, &query, limit) {
            Ok(h) => h,
            Err(e) => { print!("{{\"ok\":false,\"error\":{}}}", json_str(&e.to_string())); return; }
        }
    };
    if !list
        && let Some(hint) = context_hint(&context, &query)
    {
        hits.truncate(limit.saturating_sub(1));
        hits.insert(0, hint);
    }
    let out = serde_json::json!({"ok": true, "query": query, "results": hits});
    print!("{}", out);
}

fn search_all(conn: &Connection) -> rusqlite::Result<Vec<Hit>> {
    let mut stmt = conn.prepare("SELECT question, answer, commands, tags, source FROM qa ORDER BY id")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    let mut hits = Vec::new();
    for row in rows {
        let (question, answer, commands_json, _tags, source) = row?;
        let commands: Vec<String> = serde_json::from_str(&commands_json).unwrap_or_default();
        hits.push(Hit { question, answer, commands, score: 0, source });
    }
    Ok(hits)
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"unknown error\"".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_drops_stopwords_and_case() {
        assert_eq!(tokenize("How do I quit Vim?"), vec!["quit", "vim"]);
        assert!(tokenize("what is a").is_empty());
        assert_eq!(tokenize("open a new tab"), vec!["open", "new", "tabpage"]);
        assert_eq!(tokenize("indent with tabs"), vec!["indent", "with", "tabs"]);
    }

    #[test]
    fn token_forms_handle_plurals_and_suffixes() {
        assert!(token_forms("windows").contains(&"window".to_string()));
        assert!(token_forms("splitting").contains(&"split".to_string()));
        assert!(token_forms("stopped").contains(&"stop".to_string()));
    }

    #[test]
    fn expand_tokens_adds_synonyms() {
        let expanded = expand_tokens(&["exit".to_string()]);
        for word in ["exit", "quit", "close", "leave"] {
            assert!(expanded.contains(&word.to_string()), "missing {word}");
        }
    }

    #[test]
    fn fts_query_builds_prefix_or_terms() {
        let q = fts_query("quit vim").unwrap();
        assert!(q.contains("\"quit\"*"));
        assert!(q.contains("\"vim\"*"));
        assert!(q.contains(" OR "));
        assert_eq!(fts_query("how do i"), None);
    }

    #[test]
    fn edit_distance_and_fuzzy_match() {
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("splitt", "split"), 1);
        assert!(fuzzy_match("splitt", "split the window"));
        assert!(!fuzzy_match("abc", "abc")); // too short to fuzz
    }

    #[test]
    fn context_hint_only_for_closing_questions() {
        let hint = context_hint("dashboard", "how do i close it?").unwrap();
        assert_eq!(hint.commands, vec!["q"]);
        assert_eq!(context_hint("dashboard", "close the window"), None);
        assert_eq!(context_hint("dashboard", "save the file"), None);
        let buffer = context_hint("buffer", "close it").unwrap();
        assert_eq!(buffer.commands[0], ":wq");
        assert_eq!(context_hint("buffer", "how do I exit insert mode").unwrap().commands[0], "<Esc>");
        assert_eq!(context_hint("", "copy visual selection").unwrap().commands, vec!["y"]);
        assert_eq!(context_hint("terminal", "scroll up").unwrap().commands, vec!["<C-\\><C-n>"]);
        assert_eq!(context_hint("buffer", "insert a line"), None);
    }

    #[test]
    fn junk_is_not_a_command() {
        for junk in ["====", "to", "//", "file", "one", "me", "thirty4", "2001", "-o"] {
            assert!(!looks_like_command(junk), "{junk}");
        }
        for ok in ["dd", ":q!", "<C-w>v", "3w", "G", "ciw", ">>"] {
            assert!(looks_like_command(ok), "{ok}");
        }
    }

    #[test]
    fn section_heading_parsing() {
        assert_eq!(
            parse_section_heading("*03.1*\tWord movement"),
            Some(("03.1".to_string(), "Word movement".to_string()))
        );
        assert_eq!(parse_section_heading("*intro*"), None);
        assert_eq!(
            parse_section_heading("*10.2*\tSubstitution\t\t*find-replace*"),
            Some(("10.2".to_string(), "Substitution".to_string()))
        );
        assert_eq!(parse_section_heading("plain text"), None);
    }

    #[test]
    fn commands_are_extracted_and_deduped() {
        let cmds = extract_commands("\"G\" and \"G\"\n:wq\n:q all\n");
        assert!(cmds.contains(&"G".to_string()));
        assert!(cmds.contains(&":wq".to_string()));
        assert!(cmds.contains(&":q".to_string()));
        assert_eq!(cmds.iter().filter(|c| c.as_str() == "G").count(), 1);
    }

    #[test]
    fn reseeds_and_reindexes_when_docs_change() {
        let dir = std::env::temp_dir().join(format!("whatthe-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |body: &str| {
            std::fs::write(dir.join("usr_01.txt"), format!("About the manuals\n\n*01.1*\tIntro\n\n{body}\n")).unwrap();
        };
        let conn = Connection::open_in_memory().unwrap();
        let d = dir.to_str().unwrap();

        write("old text about zebras");
        ensure_db(&conn, Some(d)).unwrap();
        assert!(!search_fts(&conn, "zebras", 5).unwrap().is_empty());

        std::thread::sleep(std::time::Duration::from_millis(20));
        write("new text about giraffes");
        ensure_db(&conn, Some(d)).unwrap();
        assert!(search_fts(&conn, "zebras", 5).unwrap().is_empty());
        let hits = search_fts(&conn, "giraffes", 5).unwrap();
        assert_eq!(hits[0].source, "usr_01.txt 01.1");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("héllo", 2), "h...");
        assert_eq!(truncate("short", 10), "short");
    }
}
