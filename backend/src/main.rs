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
    let cur = dir.as_ref().map(|d| (d.to_string_lossy().to_string(), format!("v100 {}", doc_mtime(d))));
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
    let mut motions: Vec<(String, String, String)> = Vec::new();
    let mut stmt = match conn.prepare("INSERT INTO qa(question, answer, commands, tags, source) VALUES (?1, ?2, ?3, ?4, ?5)") {
        Ok(s) => s,
        Err(_) => return 0,
    };
    for f in files {
        let text = match std::fs::read_to_string(&f) { Ok(t) => t, Err(_) => continue };
        let fname = f.file_name().and_then(|n| n.to_str()).unwrap_or("usr");
        let (title, sections) = parse_usr_manual(&text, fname);
        for sec in sections {
            // the chapter title ("Moving around") repeats on every section and only adds noise to search
            let question = sec.heading.clone();
            let commands = extract_commands(&sec.body);
            let tags = format!("{} {}", fname.replace(".txt",""), title.to_lowercase());
            let ans = truncate(&sec.body, 700);
            let src = format!("{} {}", fname, sec.tag);
            if stmt.execute(params![question, ans, serde_json::to_string(&commands).unwrap_or("[]".into()), tags, src]).is_ok() {
                total += 1;
            }
        }
    }
    // reference manual: one entry per tagged definition, e.g. "*gcc*" or "*:q* *:quit*"
    let mut refs: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                // the user-facing reference; the rest is Lua/API/plugin/developer docs
                matches!(n.trim_end_matches(".txt"),
                    "quickref" | "change" | "cmdline" | "diagnostic" | "diff" | "editing" | "fold" | "insert"
                    | "lsp" | "map" | "motion" | "options" | "pattern" | "quickfix" | "recover" | "repeat"
                    | "scroll" | "spell" | "tabpage" | "tagsrch" | "terminal" | "undo" | "various"
                    | "visual" | "windows")
            })
        })
        .collect();
    refs.sort();
    for f in refs {
        let text = match std::fs::read_to_string(&f) { Ok(t) => t, Err(_) => continue };
        let fname = f.file_name().and_then(|n| n.to_str()).unwrap_or("ref");
        let entries = if matches!(fname, "index.txt" | "quickref.txt") { parse_table(&text) } else { parse_reference(&text) };
        for e in entries {
            if fname == "motion.txt"
                && let Some(key) = e.tags.iter().min_by_key(|t| t.chars().count())
                && is_motion_key(key)
            {
                motions.push((key.clone(), e.question.clone(), e.body.clone()));
            }
            let src = format!("{} {}", fname, e.tags[0]);
            let tags = format!("{} {}", fname.replace(".txt", ""), e.tags.join(" "));
            if stmt.execute(params![e.question, e.body, serde_json::to_string(&e.commands).unwrap_or("[]".into()), tags, src]).is_ok() {
                total += 1;
            }
        }
    }
    // the manual documents "y{motion}" once; readers ask about the combination ("copy to the end of the line")
    for (verb, op) in [("yank", "y"), ("delete", "d"), ("change", "c")] {
        for (key, desc, body) in &motions {
            let cmd = format!("{op}{key}");
            let question = format!("{verb} {}", lower_first(desc.split('.').next().unwrap_or(desc).trim()));
            let answer = format!("{cmd}\t\t{question}\n\n{}", truncate(body, 300));
            let tags = format!("motion {cmd}");
            let commands = serde_json::to_string(std::slice::from_ref(&cmd)).unwrap_or("[]".into());
            if stmt.execute(params![question, answer, commands, tags, format!("motion.txt {cmd}")]).is_ok() {
                total += 1;
            }
        }
    }
    total
}

/// Keys that stand on their own in a combination: `$`, `w`, `iw`, `gg`, but not `f` or `r` (they need an argument).
fn is_motion_key(t: &str) -> bool {
    let mut cs = t.chars();
    let first = cs.next().unwrap_or(' ');
    let len = t.chars().count();
    (len == 1 && !matches!(first, 'f' | 'F' | 't' | 'T' | 'r' | 'm' | 'q' | '@' | '\'' | '`' | 'i' | 'a' | 'z' | 'Z' | 'g'))
        || (len == 2 && !matches!(first, 'f' | 'F' | 't' | 'T' | 'r' | 'm' | 'q' | '@' | '\'' | '`' | '<'))
}

fn lower_first(s: &str) -> String {
    match s.char_indices().next() {
        Some((_, c)) => format!("{}{}", c.to_lowercase(), &s[c.len_utf8()..]),
        None => String::new(),
    }
}

struct RefEntry { tags: Vec<String>, question: String, body: String, commands: Vec<String> }

// "  Commenting\t\t*commenting*" -> Some(("Commenting", ["commenting"]))
fn parse_tag_line(line: &str) -> Option<(String, Vec<String>)> {
    let t = line.trim();
    if !t.ends_with('*') { return None; }
    let mut tags = Vec::new();
    let mut words: Vec<&str> = t.split_whitespace().collect();
    while let Some(w) = words.last() {
        if w.len() > 2 && w.starts_with('*') && w.ends_with('*') && !w[1..w.len() - 1].contains('*') {
            tags.insert(0, w[1..w.len() - 1].to_string());
            words.pop();
        } else {
            break;
        }
    }
    if tags.is_empty() { return None; }
    Some((words.join(" "), tags))
}

// "- "grn" is mapped to |vim.lsp.buf.rename()|" -> "lsp rename": the API name is
// the only human-readable title these bullets carry
fn mapped_api(line: &str) -> Option<String> {
    let rest = line.split("is mapped to |").nth(1)?;
    let api = rest.split(['|', '(']).next()?;
    let words: Vec<&str> = api.split('.').filter(|w| !matches!(*w, "vim" | "buf")).collect();
    (api.starts_with("vim.") && words.len() > 1).then(|| words.join(" "))
}

// "hover({config})   *vim.lsp.buf.hover()*" followed by "    Displays hover information ..."
// -> "vim.lsp.buf.hover()" => that first sentence: what the API does, in the manual's words
fn api_summaries(lines: &[&str]) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_end();
        let Some(tag) = t.strip_suffix('*').and_then(|r| r.rsplit_once('*')).map(|(_, tag)| tag) else { continue };
        if !tag.starts_with("vim.") || !tag.ends_with("()") { continue; }
        let prose = lines[i + 1..].iter().map(|l| l.trim()).find(|l| !l.is_empty());
        if let Some(p) = prose.filter(|p| p.chars().next().is_some_and(char::is_uppercase)) {
            let sentence = p.split_once(". ").map_or(p, |(a, _)| a).trim_end_matches('.');
            out.insert(tag.to_string(), sentence.to_string());
        }
    }
    out
}

fn mapped_tag(line: &str) -> Option<&str> {
    line.split("is mapped to |").nth(1)?.split('|').next()
}

// The fixed header lines of an option definition in options.txt.
fn option_header(l: &str) -> bool {
    ["(", "local to", "global", "Disallowed in", "{not available", "not in |", "only when"]
        .iter()
        .any(|p| l.starts_with(p))
}

// A heading like ":[range]sor[t][!] [b][f]..." is syntax, not a description; the prose line
// under it says what the command does.
fn first_prose(body: &str) -> Option<&str> {
    body.lines().map(str::trim).find(|l| {
        l.len() >= 20
            && !l.starts_with(':')
            && !l.starts_with('[')
            && !l.starts_with("CTRL-")
            && !l.starts_with('"')
            && l.chars().filter(|c| c.is_lowercase()).count() >= 5
    })
}

fn parse_reference(text: &str) -> Vec<RefEntry> {
    let lines: Vec<&str> = text.lines().collect();
    let apis = api_summaries(&lines);
    let is_rule = |l: &str| { let t = l.trim(); t.len() > 10 && (t.chars().all(|c| c == '=') || t.chars().all(|c| c == '-')) };
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let Some((heading, mut tags)) = parse_tag_line(lines[i]) else { i += 1; continue };
        i += 1;
        // several tag lines in a row belong to the same definition
        while let Some((_, more)) = lines.get(i).and_then(|l| parse_tag_line(l)) { tags.extend(more); i += 1; }
        let start = i;
        while i < lines.len() && parse_tag_line(lines[i]).is_none() && !is_rule(lines[i]) { i += 1; }
        // a tagged block can hold more definitions ("{cmd}<Tab>{description}" or "- "grn" is mapped to ...")
        let mut chunks: Vec<(Option<String>, Vec<&str>)> = vec![(None, Vec::new())];
        for l in &lines[start..i] {
            let started = !chunks[0].1.is_empty();
            match definition_command(l) {
                Some(cmd) if started => chunks.push((Some(cmd), Vec::new())),
                // every bullet is its own task, so its own entry
                None if started && l.starts_with("- ") => chunks.push((None, Vec::new())),
                _ => {}
            }
            chunks.last_mut().unwrap().1.push(l);
        }
        for (n, (cmd, chunk)) in chunks.into_iter().enumerate() {
            let body = clean_body(&chunk.join("\n"));
            if body.is_empty() { continue; }
            // first line is usually "gcc\t\t\tComment or uncomment ..."; the description is the last column
            let first = body.lines().next().unwrap_or("");
            let mut desc = first.split('\t').rfind(|s| !s.trim().is_empty()).unwrap_or(first).trim();
            // option entries start with their header ("(default off)", "local to window",
            // "Disallowed in |modeline|.") before the real text
            if option_header(desc) {
                desc = body.lines().skip(1).map(str::trim)
                    .find(|l| l.len() > 15 && !option_header(l))
                    .unwrap_or(desc);
            }
            // "- `]d` jumps to the next diagnostic in the buffer. |]d-default|" -> the prose part
            if let Some((_, tail)) = first.strip_prefix("- `").and_then(|r| r.split_once('`')) {
                desc = tail.split(" |").next().unwrap_or(tail).trim();
            }
            // "h" as a title says nothing; the description line does
            let syntax_heading = heading.starts_with(':') || heading.starts_with('[');
            let summary = mapped_tag(chunk[0]).and_then(|t| apis.get(t));
            let question = match (summary, mapped_api(chunk[0])) {
                (Some(s), _) => truncate(s, 80),
                (None, Some(api)) => api,
                (None, None) => match () {
                    _ if n == 0 && !syntax_heading && heading.len() >= desc.len() => heading.clone(),
                    _ if syntax_heading => first_prose(&body).map_or_else(|| truncate(desc, 80), |p| truncate(p, 80)),
                    _ => truncate(desc, 80),
                },
            };
            let mut commands: Vec<String> = cmd.into_iter().collect();
            if n == 0 {
                if let Some(c) = chunk.first().and_then(|l| definition_command(l)) { commands.push(c); }
                // a "- \"gra\" is mapped to ..." bullet is one key; the heading's tags belong to its siblings
                for t in tags.iter().filter(|_| mapped_tag(chunk[0]).is_none()) {
                    if let Some(c) = tag_command(t).filter(|c| !commands.contains(c)) { commands.push(c); }
                }
            }
            commands.truncate(6);
            // the sidebar is about what to type; skip prose-only entries
            if commands.is_empty() { continue; }
            out.push(RefEntry { tags: tags.clone(), question, body: truncate(&body, 700), commands });
        }
    }
    out
}

// "v_y" -> "y", "i_CTRL-R" -> "<C-R>", "'spell'" -> ":set spell"
fn tag_command(tag: &str) -> Option<String> {
    // quickref section tags like "Q_pa"
    if tag.starts_with("Q_") { return None; }
    // substitute flags are tagged ":s_g", ":s_c"; the typed form is ":s///g"
    if let Some(flag) = tag.strip_prefix(":s_") {
        return match flag.chars().count() {
            1 => Some(format!(":s///{flag}")),
            5 if flag == "flags" => Some(":s".to_string()),
            _ => None,
        };
    }
    let key = match tag.split_once('_') {
        Some((m, k)) if matches!(m, "v" | "i" | "c" | "o" | "t" | "n") && !k.is_empty() => k,
        _ => tag,
    };
    let key = match key.strip_prefix('\'').and_then(|k| k.strip_suffix('\'')) {
        Some(opt) if !opt.is_empty() => return Some(format!(":set {opt}")),
        _ => ctrl_keys(key),
    };
    looks_like_command(&key).then_some(key)
}

// index.txt / quickref.txt: "|p|\t\t[\"x]p\t\t2  put the text [from register x] after the"
// plus indented continuation lines; one command per row
/// ":q[uit]! {arg}" -> ":q!"
fn expand_optional(col: &str) -> Vec<String> {
    let mut cmd: String = col.split_whitespace().next().unwrap_or("").to_string();
    while let (Some(a), Some(b)) = (cmd.find('['), cmd.find(']')) {
        if a > b { break; }
        cmd.replace_range(a..=b, "");
    }
    if !cmd.starts_with(':') { return Vec::new(); }
    looks_like_command(&cmd).then_some(cmd).into_iter().collect()
}

fn parse_table(text: &str) -> Vec<RefEntry> {
    let mut out: Vec<RefEntry> = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('|') {
            let Some((tag, cols)) = rest.split_once('|') else { continue };
            let Some(cmd) = tag_command(tag) else { continue };
            let desc = cols.split('\t').rfind(|c| !c.trim().is_empty()).unwrap_or("").trim();
            // index.txt starts the description with a note number ("2  put ...")
            let desc = desc.trim_start_matches(|c: char| c.is_ascii_digit()).trim();
            let mut commands = vec![cmd];
            // ":q[uit]!" is shown in the second column; the short form keeps the "!"
            for short in expand_optional(cols.split('\t').find(|c| !c.trim().is_empty()).unwrap_or("")) {
                if !commands.contains(&short) { commands.push(short); }
            }
            out.push(RefEntry { tags: vec![tag.to_string()], question: desc.to_string(), body: line.to_string(), commands });
        } else if line.starts_with('\t') && !line.trim().is_empty() {
            if let Some(e) = out.last_mut().filter(|e| e.body.lines().count() < 4) {
                e.question = format!("{} {}", e.question, line.trim()).trim().to_string();
                e.body = format!("{}\n{}", e.body, line);
            }
        } else if let Some(e) = out.last_mut() {
            // stop extending once the table row ended
            e.body.push('\n');
        }
    }
    for e in &mut out { e.body = e.body.trim().to_string(); e.question = truncate(&e.question, 120); }
    out.retain(|e| !e.question.is_empty());
    out
}

// ":q[uit]!\t\tQuit without writing" -> ":q!", '- "grn" is mapped to ...' -> "grn"
fn definition_command(line: &str) -> Option<String> {
    // bullets that map a key: - "grn" is mapped to |vim.lsp.buf.rename()|
    let bullet = line.strip_prefix("- \"").and_then(|r| r.split_once('"'))
        .or_else(|| line.strip_prefix("- |").and_then(|r| r.split_once('|')));
    if let Some((cmd, tail)) = bullet {
        // '- "gra" (Normal and Visual mode) is mapped to ...'
        let tail = tail.trim_start();
        let tail = if tail.starts_with('(') { tail.split_once(')').map_or(tail, |(_, t)| t.trim_start()) } else { tail };
        return (tail.starts_with("is mapped") && looks_like_command(cmd)).then(|| cmd.to_string());
    }
    // diagnostic defaults: "- `]d` jumps to the next diagnostic in the buffer."; one space and a
    // lowercase verb, so aligned option tables ("- `rgb`\t\tDecides ...") stay out
    if let Some((cmd, tail)) = line.strip_prefix("- `").and_then(|r| r.split_once('`')) {
        let prose = tail.strip_prefix(' ').is_some_and(|t| t.chars().next().is_some_and(|c| c.is_ascii_lowercase()));
        let cmd = ctrl_keys(&cmd.replace("<C-w>", "<C-W>"));
        return (prose && !cmd.starts_with(':') && looks_like_command(&cmd)).then_some(cmd);
    }
    if line.starts_with(char::is_whitespace) || !line.contains('\t') { return None; }
    // ":wq {file}" is a variant of the entry above, not a task of its own
    if line.split('\t').next()?.contains('{') { return None; }
    // "2. qa\t- start recording" is a numbered list item, not a definition
    let lead = line.split_whitespace().next()?;
    if lead.len() > 1 && lead.ends_with('.') && lead[..lead.len() - 1].chars().all(|c| c.is_ascii_digit()) { return None; }
    // "CTRL-W gf" -> "CTRL-Wgf", ":tabe[dit] {file}" -> ":tabe[dit]"
    let syntax: String = line.split('\t').next()?.split_whitespace()
        .take_while(|w| !w.starts_with(['{', '[', '+', '|', '"']))
        .collect();
    // "2." is a list item; "<" and ">" need a motion
    if (syntax.len() > 1 && syntax.ends_with('.')) || matches!(syntax.as_str(), "<" | ">") { return None; }
    let mut cmd = String::new();
    let mut depth = 0;
    for c in syntax.chars() {
        match c { '[' => depth += 1, ']' => depth -= 1, _ if depth == 0 => cmd.push(c), _ => {} }
    }
    let cmd = ctrl_keys(&cmd);
    looks_like_command(&cmd).then_some(cmd)
}

// "CTRL-R" -> "<C-R>", "CTRL-W_v" -> "<C-W>v", "CTRL-X_CTRL-P" -> "<C-X><C-P>"
fn ctrl_keys(key: &str) -> String {
    if !key.contains("CTRL-") { return key.to_string(); }
    let mut out = String::new();
    let mut rest = key;
    while let Some(i) = rest.find("CTRL-") {
        out.push_str(rest[..i].trim_end_matches('_'));
        let after = &rest[i + 5..];
        let Some(c) = after.chars().next() else { out.push_str("CTRL-"); break };
        out.push_str(&format!("<C-{c}>"));
        rest = after[c.len_utf8()..].trim_start_matches('_');
    }
    out.push_str(rest);
    out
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
    // register prefixes typed in examples: "+y, "*p, "ay, "0p
    for (i, c) in body.char_indices() {
        if c != '"' { continue; }
        let rest = &body[i + 1..];
        let mut it = rest.chars();
        if let (Some(reg), Some(cmd)) = (it.next(), it.next())
            && (reg.is_ascii_alphanumeric() || matches!(reg, '+' | '*' | '_' | '-' | ':' | '/'))
            && matches!(cmd, 'y' | 'p' | 'Y' | 'P')
        {
            push(format!("\"{reg}{cmd}"));
        }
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
        // ":e[dit][!]" is help notation for ":e"/":edit", which come from the tags
        return rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '%' || c == '!') && !rest.contains('[');
    }
    // key notation, possibly followed by keys: "<C-r>", "<C-w>v"
    if s.starts_with('<') && s.contains('>') {
        return s.len() > 2;
    }
    if s.chars().all(|c| c.is_ascii_digit()) || s.starts_with('-') || s.starts_with('+') || s.contains("//") {
        return false;
    }
    // words like "WORD", "LSP"
    if s.len() >= 3 && s.chars().all(|c| c.is_ascii_uppercase()) {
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

fn tokenize(s: &str) -> Vec<String> {
    let stop = [
        "how", "do", "the", "in", "to", "is", "my", "me", "of", "and", "or", "can", "what", "i", "a",
        "please", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
        "this", "that", "there", "then", "from", "with", "for", "on", "at", "by", "as", "be", "so", "up", "if", "it",
        "current", "currently", "whole", "entire", "vim", "nvim", "neovim",
    ];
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
        "switch" => &["switch", "window", "tab", "buffer"],
        "start" | "begin" | "beginning" | "top" | "first" => &["start", "first", "top"],
        "end" | "last" | "bottom" => &["end", "last", "bottom"],
        "append" | "insert" => &["append", "insert"],
        "show" | "display" | "list" | "see" | "view" | "check" => &["show", "display", "list"],
        "highlight" | "hl" => &["highlight", "hlsearch"],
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

fn search(conn: &Connection, query: &str, limit: usize, context: &str) -> rusqlite::Result<Vec<Hit>> {
    // Several entries can share one command (:range, <C-W>gf, ...); the extra pool keeps enough
    // distinct commands to fill the sidebar after they are collapsed.
    let pool = limit * 4;
    // Try FTS5 first; if score is weak, merge in fuzzy scan for typo tolerance.
    let mut fts_hits = search_fts(conn, query, pool, context).unwrap_or_default();
    
    // If FTS found nothing or top result has weak score (<100), also run fuzzy scan
    let needs_fuzzy = fts_hits.is_empty() || (fts_hits.first().map(|h| h.score).unwrap_or(0) < 100);
    
    if needs_fuzzy {
        let scan_hits = search_scan(conn, query, pool)?;
        // Merge scan results, keeping FTS deduped
        let mut seen: std::collections::HashSet<String> = fts_hits.iter().map(|h| h.question.clone()).collect();
        for hit in scan_hits {
            if seen.insert(hit.question.clone()) {
                fts_hits.push(hit);
            }
        }
        fts_hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    }

    Ok(collapse(fts_hits, limit))
}

fn opens_terminal(query: &str) -> bool {
    let expanded = expand_tokens(&tokenize(query));
    expanded.iter().any(|t| matches!(t.as_str(), "open" | "new" | "start" | "launch" | "run" | "shell" | "split"))
}

// In a terminal, "move it left" is about the current window; phrase it the way the manual
// describes the window command so <C-W>H/L/K/J wins over word motions.
fn context_query(context: &str, query: &str) -> Option<String> {
    if context != "terminal" { return None; }
    // forms, not synonyms: synonyms of "top" include "start", which is an opening verb
    let forms: Vec<String> = tokenize(query).iter().flat_map(|t| token_forms(t)).collect();
    let has = |words: &[&str]| forms.iter().any(|t| words.contains(&t.as_str()));
    if has(&[
        "open", "new", "start", "launch", "run", "shell", "split", "resize", "close", "quit", "exit",
        "leave", "scroll", "copy", "paste", "search", "find", "clear", "kill", "restart",
    ]) {
        return None;
    }
    let windowish = has(&["terminal", "window", "panel", "pane", "buffer"])
        || has(&["move", "put", "place", "send", "dock", "position", "make", "drag"]);
    if !windowish { return None; }
    let dir = if has(&["left", "leftmost"]) {
        "far left, using the full height"
    } else if has(&["right", "rightmost"]) {
        "far right, using the full height"
    } else if has(&["top", "above", "upper"]) {
        "very top, using the full width"
    } else if has(&["bottom", "below", "lower"]) {
        "very bottom, using the full width"
    } else {
        return None;
    };
    Some(format!("move the current window to be at the {dir} of the screen"))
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

fn search_fts(conn: &Connection, query: &str, limit: usize, context: &str) -> Option<Vec<Hit>> {
    let q = fts_query(query)?;
    // bm25 picks candidates; rerank() orders them
    let mut stmt = conn.prepare(
        "SELECT qa.question, qa.answer, qa.commands, qa.tags, qa.source, bm25(qa_fts, 5.0, 1.0, 3.0, 2.0, 1.0) AS rank
         FROM qa_fts JOIN qa ON qa.id = qa_fts.rowid
         WHERE qa_fts MATCH ?1
         ORDER BY rank
         LIMIT 200"
    ).ok()?;
    let rows = stmt.query_map(params![q], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, f64>(5).unwrap_or(0.0),
        ))
    }).ok()?;
    let tokens = tokenize(query);
    let mut hits: Vec<Hit> = Vec::new();
    for row in rows.flatten() {
        let (question, answer, commands_json, tags, source, rank) = row;
        let commands: Vec<String> = serde_json::from_str(&commands_json).unwrap_or_default();
        // the quick reference is exactly "command + short description", the best answer source
        let bonus = if source.starts_with("quickref") { 2 } else { 0 };
        let score = (rerank(&tokens, &question, &tags, &commands, &answer) + bonus) * 100 - rank as i64;
        hits.push(Hit { question, answer, commands, score, source });
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    // a command that several good matches agree on (manual, reference, quickref) is likely the answer
    let top: Vec<Vec<String>> = hits.iter().take(40).map(|h| h.commands.clone()).collect();
    for h in hits.iter_mut().take(40) {
        let votes = top.iter().filter(|c| c.iter().any(|x| h.commands.contains(x))).count() as i64 - 1;
        h.score += votes * 150;
    }
    // you are already in a terminal: :terminal is not the answer to a question about this one
    if context == "terminal" && !opens_terminal(query) {
        for h in hits.iter_mut() {
            if h.commands.iter().any(|c| matches!(c.as_str(), ":terminal" | ":te" | ":term")) {
                h.score -= 500;
            }
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    hits.truncate(limit);
    Some(hits)
}

// "gf" and "<C-W>gf" are the same key in two places; keep the guard so "d" and "<C-W>d" (delete
// vs diagnostics) stay apart
fn command_key(cmd: &str) -> String {
    let lower = cmd.trim().to_lowercase();
    match lower.rfind('>') {
        Some(i) if lower[i + 1..].chars().count() >= 2 => lower[i + 1..].to_string(),
        _ => lower,
    }
}

// The manual lists a command and its twins as separate entries (gf, gF, <C-W>gf) and repeats some
// texts in two files, so the same answer showed up as several rows. Collapse them into one row
// that carries every command, which also frees the other slots.
fn collapse(hits: Vec<Hit>, limit: usize) -> Vec<Hit> {
    let mut out: Vec<Hit> = Vec::new();
    let mut by_title: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut by_cmd: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for h in hits {
        let title = title_key(&h.question);
        let mut keys: Vec<String> = h.commands.iter().map(|c| command_key(c)).collect();
        keys.sort();
        let key = keys.join(" ");
        match by_title.get(&title).or_else(|| by_cmd.get(&key)).copied() {
            Some(i) => {
                for c in &h.commands {
                    if !out[i].commands.contains(c) { out[i].commands.push(c.clone()); }
                }
            }
            None => {
                by_title.insert(title, out.len());
                by_cmd.insert(key, out.len());
                out.push(h);
            }
        }
        if out.len() == limit { break; }
    }
    // the plain command leads: "gf  <C-W>gf" reads better than the other way round
    for h in out.iter_mut() {
        h.commands.sort_by_key(|c| c.chars().count());
    }
    out
}

// same title, different punctuation: ":s///g" and ":s///g." are one answer
fn title_key(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect::<String>().trim().to_string()
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).flat_map(token_forms).collect()
}

// Manual entries are written as imperatives ("Show the line number ..."), so the verb of the
// question matches almost everything and separates nothing.
fn weak_word(t: &str) -> bool {
    const WEAK: [&str; 11] = ["show", "print", "display", "list", "see", "view", "check", "set", "get", "use", "make"];
    WEAK.contains(&t)
}

// An entry that only applies in one place says so ("...under the cursor", "in Visual mode"). When
// the question does not mention that place, the plainer command is usually the answer it wants.
const PRECONDITIONS: [(&str, &[&str]); 3] = [
    ("under the cursor", &["cursor"]),
    ("visual mode", &["visual", "select"]),
    ("insert mode", &["insert"]),
];

fn precondition_penalty(forms: &[String], question: &str) -> i64 {
    let q = question.to_lowercase();
    PRECONDITIONS
        .iter()
        .filter(|(phrase, _)| q.contains(phrase))
        .filter(|(_, triggers)| !triggers.iter().any(|t| forms.iter().any(|f| f == t)))
        .count() as i64
}

// Score one candidate: words the user typed count more than their synonyms, the title, tags and
// commands count more than the body, and covering every word of the question counts most.
fn rerank(tokens: &[String], question: &str, tags: &str, commands: &[String], answer: &str) -> i64 {
    let strong: Vec<&String> = tokens.iter().filter(|t| !weak_word(t)).collect();
    let tokens: Vec<&String> = if strong.is_empty() { tokens.iter().collect() } else { strong };
    let first_line = answer.lines().next().unwrap_or("");
    let fields: [(Vec<String>, i64); 5] = [
        (words(question), 6),
        (words(tags), 6),
        (words(&commands.join(" ")), 5),
        (words(first_line), 3),
        (words(answer), 1),
    ];
    let field_score = |forms: &[String]| -> i64 {
        fields.iter()
            .filter(|(ws, _)| ws.iter().any(|w| forms.iter().any(|f| w == f || (f.len() >= 4 && w.len() >= 4 && (w.starts_with(f.as_str()) || f.starts_with(w.as_str()))))))
            .map(|(_, wt)| *wt)
            .max()
            .unwrap_or(0)
    };
    let mut score = 0;
    let mut covered = 0;
    for t in &tokens {
        let forms = token_forms(t);
        let direct = field_score(&forms);
        let syn_forms: Vec<String> = forms.iter().flat_map(|f| synonyms(f).iter().map(|s| s.to_string())).collect();
        let via_syn = field_score(&syn_forms)* 3 / 4;
        let best = direct.max(via_syn);
        if best > 0 { covered += 1; }
        score += best;
    }
    let n = tokens.len().max(1) as i64;
    let forms: Vec<String> = tokens.iter().flat_map(|t| token_forms(t)).collect();
    // all words matched beats many matches of one word
    score + 8 * covered * covered / n + if commands.is_empty() { 0 } else { 2 }
        - 2 * precondition_penalty(&forms, question)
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
    let search_query = context_query(&context, &query).unwrap_or_else(|| query.clone());
    let mut hits = if list {
        // return all
        match search_all(&conn) {
            Ok(h) => h,
            Err(e) => { print!("{{\"ok\":false,\"error\":{}}}", json_str(&e.to_string())); return; }
        }
    } else {
        match search(&conn, &search_query, limit, &context) {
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
        assert_eq!(tokenize("How do I quit Vim?"), vec!["quit"]);
        assert!(tokenize("what is a").is_empty());
        assert_eq!(tokenize("open a new tab"), vec!["open", "new", "tabpage"]);
        assert_eq!(tokenize("indent with tabs"), vec!["indent", "tabs"]);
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
        let q = fts_query("quit window").unwrap();
        assert!(q.contains("\"quit\"*"));
        assert!(q.contains("\"window\"*"));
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
    fn reference_entries_get_commands_from_tags_and_definitions() {
        let text = "\t\t\t\t\t\t\t*:q* *:quit*\n:q[uit]\t\t\tQuit the current window.\n\n:q[uit]!\t\tQuit without writing.\n\n:wq {file}\t\tWrite to {file} and quit.\n\n\t\t\t\t\t\t\t*i_CTRL-X_CTRL-P*\nCTRL-X CTRL-P\t\tComplete backwards.\n\nLSP\t\t\t\t\t\t*lsp-defaults*\n- \"grn\" is mapped to |vim.lsp.buf.rename()|\n\t\t\t\t\t\t\t*'spell'*\n'spell'\t\tboolean\t(default off)\n";
        let e = parse_reference(text);
        let cmds: Vec<Vec<String>> = e.iter().map(|e| e.commands.clone()).collect();
        assert_eq!(cmds[0], vec![":q", ":quit"]);
        assert_eq!(cmds[1], vec![":q!"]);
        assert!(!cmds.iter().any(|c| c.contains(&":wq".to_string())));
        assert!(cmds.contains(&vec!["<C-X><C-P>".to_string()]));
        assert!(cmds.contains(&vec!["grn".to_string()]));
        assert!(cmds.iter().any(|c| c.contains(&":set spell".to_string())));
    }

    #[test]
    fn twin_commands_collapse_into_one_row() {
        let hit = |q: &str, cmds: &[&str]| Hit {
            question: q.into(),
            answer: String::new(),
            commands: cmds.iter().map(|s| s.to_string()).collect(),
            score: 0,
            source: String::new(),
        };
        let out = collapse(
            vec![
                hit("Open a new tabpage and edit the file name.", &["<C-W>gf"]),
                hit("edit the file whose name is under the cursor", &["gf"]),
                hit("delete N lines", &["dd"]),
                hit("delete [range] lines", &["d"]),
                hit("show diagnostics", &["<C-W>d"]),
            ],
            5,
        );
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].commands, vec!["gf", "<C-W>gf"]);
        // "d" (delete) and "<C-W>d" (diagnostics) are different commands
        assert!(out.iter().any(|h| h.commands == vec!["<C-W>d"]));
        assert!(out.iter().any(|h| h.commands == vec!["d"]));
    }

    #[test]
    fn syntax_headings_get_their_prose_title() {
        assert_eq!(first_prose(":[range]sor[t][!] [b][f]\n\tSort the lines.\n"), None);
        assert_eq!(
            first_prose(":[count]tabe[dit]\n\tOpen a new tab page and edit {file}.\n"),
            Some("Open a new tab page and edit {file}.")
        );
        assert_eq!(title_key("Open a new tabpage. "), title_key("open a new tabpage"));
        assert_ne!(title_key(":s///g"), title_key(":s///c"));
    }

    #[test]
    fn lsp_and_diagnostic_defaults_become_entries() {
        let text = "GLOBAL DEFAULTS\t\t\t\t\t*gra* *grn*\n- \"gra\" (Normal and Visual mode) is mapped to |vim.lsp.buf.code_action()|\n- \"grn\" is mapped to |vim.lsp.buf.rename()|\n\nDEFAULTS\t\t\t\t\t*diagnostic-defaults*\n- `]d` jumps to the next diagnostic in the buffer. |]d-default|\n- `rgb`\t\tDecides the color format.\n\ncode_action({opts})\t\t\t\t*vim.lsp.buf.code_action()*\n    Selects a code action available at cursor position.\n\nrename({new_name})\t\t\t\t*vim.lsp.buf.rename()*\n    Renames all references to the symbol under the cursor.\n";
        let e = parse_reference(text);
        let find = |c: &str| e.iter().find(|e| e.commands == vec![c.to_string()]).map(|e| e.question.clone());
        assert_eq!(find("gra").as_deref(), Some("Selects a code action available at cursor position"));
        assert_eq!(find("grn").as_deref(), Some("Renames all references to the symbol under the cursor"));
        assert_eq!(find("]d").as_deref(), Some("jumps to the next diagnostic in the buffer."));
        assert!(find("rgb").is_none());
    }

    #[test]
    fn numbered_lists_are_not_definitions_and_bang_is_a_command() {
        assert_eq!(definition_command("2. qa\t     - start recording into register 'a'"), None);
        assert_eq!(definition_command("6. q\t     - stop recording"), None);
        assert!(looks_like_command(":!"));
        assert!(!looks_like_command(":["));
    }

    #[test]
    fn option_descriptions_skip_their_header() {
        let text = "\t\t\t\t\t\t*'number'* *'nu'*\n'number' 'nu'\tboolean\t(default off)\n\t\t\tlocal to window\n\tPrint the line number in front of each line.\n\n\t\t\t\t\t\t*'backupdir'* *'bdir'*\n'backupdir' 'bdir'\tstring\t(default \".\")\n\t\t\tglobal\n\t\t\tDisallowed in |modeline|. |no-modeline-option|\n\tList of directories for the backup file, separated with commas.\n";
        let e = parse_reference(text);
        assert_eq!(e[0].question, "Print the line number in front of each line.");
        assert_eq!(e[1].question, "List of directories for the backup file, separated with commas.");
    }

    #[test]
    fn short_commands_keep_the_bang() {
        assert_eq!(expand_optional(":q[uit]!"), vec![":q!"]);
        assert_eq!(expand_optional(":e[dit] {file}"), vec![":e"]);
        assert_eq!(expand_optional("CTRL-W q"), Vec::<String>::new());
    }

    #[test]
    fn table_rows_become_entries() {
        let e = parse_table("*Q_ud*\t\tUp-down motions\n\n|G|\tN  G\t\tgoto line N (default: last line), on the first\n\t\t\t   non-blank character\n|Q_pa|\tsection\n|p|\t\t[\"x]p\t\t2  put the text after the cursor\n");
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].commands, vec!["G"]);
        assert!(e[0].question.ends_with("non-blank character"));
        assert_eq!(e[1].question, "put the text after the cursor");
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
    fn terminal_move_questions_use_window_words() {
        assert_eq!(
            context_query("terminal", "move the terminal to the left").as_deref(),
            Some("move the current window to be at the far left, using the full height of the screen")
        );
        assert_eq!(
            context_query("terminal", "send it to the bottom").as_deref(),
            Some("move the current window to be at the very bottom, using the full width of the screen")
        );
        assert!(context_query("terminal", "make the terminal full height on the left").is_some());
        assert!(context_query("terminal", "open a terminal on the left").is_none());
        assert!(context_query("terminal", "scroll terminal to bottom").is_none());
        assert!(context_query("general", "move the terminal to the left").is_none());
        assert!(opens_terminal("open a terminal on the left"));
        assert!(!opens_terminal("move the terminal to the left"));
    }

    #[test]
    fn terminal_context_demotes_opening_a_terminal() {
        let dir = std::env::temp_dir().join(format!("whatthe-term-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("usr_01.txt"),
            "About the manuals\n\n*01.1*\tTerminal\n\n:terminal\nOpen a shell. Scroll the terminal buffer with keys.\n",
        )
        .unwrap();
        let conn = Connection::open_in_memory().unwrap();
        ensure_db(&conn, Some(dir.to_str().unwrap())).unwrap();
        let general = search_fts(&conn, "scroll terminal buffer", 5, "general").unwrap();
        let terminal = search_fts(&conn, "scroll terminal buffer", 5, "terminal").unwrap();
        assert!(general[0].commands.contains(&":terminal".to_string()));
        assert_eq!(terminal[0].score, general[0].score - 500);
        std::fs::remove_dir_all(&dir).unwrap();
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
        assert!(!search_fts(&conn, "zebras", 5, "general").unwrap().is_empty());

        std::thread::sleep(std::time::Duration::from_millis(20));
        write("new text about giraffes");
        ensure_db(&conn, Some(d)).unwrap();
        assert!(search_fts(&conn, "zebras", 5, "general").unwrap().is_empty());
        let hits = search_fts(&conn, "giraffes", 5, "general").unwrap();
        assert_eq!(hits[0].source, "usr_01.txt 01.1");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn motion_keys_that_stand_alone() {
        assert!(is_motion_key("$"));
        assert!(is_motion_key("iw"));
        assert!(is_motion_key("gg"));
        assert!(!is_motion_key("f"));
        assert!(!is_motion_key("r"));
        assert!(!is_motion_key("<End>"));
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("héllo", 2), "h...");
        assert_eq!(truncate("short", 10), "short");
    }
}
