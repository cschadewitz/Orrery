//! Command-word permission rules (#702): match a shell command by its words, not its text.
//!
//! A `titlePattern` is a regular expression over whatever the agent wrote as the title, so
//! "all git except push" written as a deny `^git push` misses `git -C repo push`. A `command`
//! rule is matched against the parsed command instead.
//!
//! A command rule can **deny** or **ask**, never **allow** (`COMMAND_ALLOW_REFUSED`, #702
//! review). Words are what the agent shows, not what runs: the executable a word resolves to,
//! the working directory, an alias, an npm script or a config file decide that, and Orrery
//! attests none of them while the agent runs the command in its own process. So a word match
//! is a hint, good for refusing or asking and never proof for an automatic yes.
//!
//! The match is lenient. The command is split into its simple commands (`&&`, `||`, `;`, `|`,
//! `&`, newlines), and a rule matches a part when the rule's program appears anywhere in it (by
//! name, so `/usr/bin/git` is `git`) and the rule's later words follow in order, with anything
//! in between: `git push` catches `git -C repo push`, `sudo git push`, `bash -c "git push"`,
//! and also `git log --grep push`. A wrong match only ever asks or refuses. The call gets the
//! strictest answer any part gets.
//!
//! A rule's `command` is written like a command: words separated by spaces, quoted where a word
//! holds a space. A final bare `*` means "and any further words": `npm *` is every npm command,
//! `git push` is `git push` and nothing else. Nothing here runs a shell.

use std::borrow::Cow;

use serde_json::Value;

use orrery_js::string;

/// One simple command as words, plus what makes it uncertain to name exactly.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandPart {
    pub words: Vec<String>,
    /// Every word broken on whitespace and quotes, for the lenient match.
    pub loose: Vec<String>,
    /// Why no rule can name this part exactly, if anything.
    pub unsure: Option<Cow<'static, str>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedCommand {
    pub parts: Vec<CommandPart>,
    /// Why the text could not be read at all; `parts` then holds one loose-only part.
    pub unreadable: Option<&'static str>,
}

/// Programs whose arguments are another command, or that change how one runs.
const WRAPPERS: &[&str] = &[
    "sudo",
    "doas",
    "su",
    "env",
    "command",
    "builtin",
    "exec",
    "eval",
    "source",
    ".",
    "xargs",
    "nohup",
    "time",
    "nice",
    "ionice",
    "timeout",
    "stdbuf",
    "chroot",
    "watch",
    "parallel",
    "script",
    "unbuffer",
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "csh",
    "tcsh",
    "busybox",
    "pwsh",
    "powershell",
    "cmd",
    "npx",
    "pnpx",
    "bunx",
    "nix-shell",
    "ssh",
];

/// A `cd` alone decides nothing; what follows it does.
const NEUTRAL: &[&str] = &["cd", "pushd", "popd"];

#[derive(Debug, Clone, Default)]
struct Token {
    text: String,
    /// The word held an unquoted `$`, backtick, glob character or brace.
    expands: bool,
    /// Operator token, not a word.
    op: bool,
    redirect: bool,
}

#[derive(Default)]
struct Tokenizer {
    tokens: Vec<Token>,
    word: String,
    in_word: bool,
    expands: bool,
}

impl Tokenizer {
    fn end(&mut self) {
        if self.in_word {
            self.tokens.push(Token {
                text: std::mem::take(&mut self.word),
                expands: self.expands,
                ..Token::default()
            });
        }
        self.word.clear();
        self.in_word = false;
        self.expands = false;
    }

    fn op(&mut self, text: &str) {
        self.tokens.push(Token {
            text: text.to_owned(),
            op: true,
            ..Token::default()
        });
    }

    fn redirect(&mut self, text: String) {
        self.tokens.push(Token {
            text,
            redirect: true,
            ..Token::default()
        });
    }
}

/// Split shell text into words and operators, or the reason it cannot be.
fn tokenize(text: &str) -> Result<Vec<Token>, &'static str> {
    let chars: Vec<char> = text.chars().collect();
    let at = |i: usize| chars.get(i).copied();
    let mut t = Tokenizer::default();
    let mut i = 0;
    while let Some(c) = at(i) {
        match c {
            ' ' | '\t' => {
                t.end();
                i += 1;
                continue;
            }
            '\r' => {
                i += 1;
                continue;
            }
            '\n' | ';' | '&' | '|' => {
                t.end();
                let next = at(i + 1);
                if (c == '&' || c == '|') && next == Some(c) {
                    t.op(if c == '&' { "&&" } else { "||" });
                    i += 2;
                } else if c == '&' && next == Some('>') {
                    t.redirect("&>".to_owned());
                    i += 2;
                } else {
                    t.op(c.encode_utf8(&mut [0; 4]));
                    i += 1;
                }
                continue;
            }
            '<' | '>' => {
                // `2>&1` and `>&2` move output between streams; anything else reads or writes a file.
                let is_fd = t.in_word && !t.word.is_empty() && t.word.bytes().all(|b| b.is_ascii_digit());
                let fd = if is_fd {
                    t.in_word = false;
                    std::mem::take(&mut t.word)
                } else {
                    t.end();
                    String::new()
                };
                let next = at(i + 1);
                if next == Some('&')
                    && let Some(d) = at(i + 2).filter(char::is_ascii_digit)
                {
                    t.redirect(format!("{fd}{c}&{d}"));
                    i += 3;
                    continue;
                }
                if next == Some('(') {
                    return Err("process substitution");
                }
                let op = match (c, next) {
                    ('>', Some('>')) => ">>",
                    ('>', Some('|')) => ">|",
                    ('<', Some('<')) => match at(i + 2) {
                        Some('<') => "<<<",
                        Some('-') => "<<-",
                        _ => "<<",
                    },
                    ('<', Some('>')) => "<>",
                    ('>', _) => ">",
                    _ => "<",
                };
                t.redirect(format!("{fd}{op}"));
                i += op.len();
                continue;
            }
            '(' | ')' => return Err("a subshell or grouping"),
            '#' if !t.in_word => {
                // A comment runs to the end of the line.
                while at(i).is_some_and(|c| c != '\n') {
                    i += 1;
                }
                continue;
            }
            _ => {}
        }
        t.in_word = true;
        match c {
            '\\' => {
                let Some(next) = at(i + 1) else {
                    return Err("a trailing backslash");
                };
                if next != '\n' {
                    t.word.push(next);
                }
                i += 2;
            }
            '\'' => {
                let Some(len) = chars[i + 1..].iter().position(|&c| c == '\'') else {
                    return Err("an unclosed quote");
                };
                t.word.extend(&chars[i + 1..i + 1 + len]);
                i += len + 2;
            }
            '"' => {
                i += 1;
                loop {
                    let Some(d) = at(i) else {
                        return Err("an unclosed quote");
                    };
                    let next = at(i + 1);
                    match d {
                        '"' => {
                            i += 1;
                            break;
                        }
                        '`' => return Err("command substitution"),
                        '$' if next == Some('(') => return Err("command substitution"),
                        '$' => t.expands = true,
                        '\\' => {
                            if let Some(escaped @ ('"' | '\\' | '$' | '`' | '\n')) = next {
                                if escaped != '\n' {
                                    t.word.push(escaped);
                                }
                                i += 2;
                                continue;
                            }
                        }
                        _ => {}
                    }
                    t.word.push(d);
                    i += 1;
                }
            }
            '`' => return Err("command substitution"),
            '$' if at(i + 1) == Some('(') => return Err("command substitution"),
            _ => {
                if matches!(c, '$' | '*' | '?' | '[' | '{' | '}' | '~') {
                    t.expands = true;
                }
                t.word.push(c);
                i += 1;
            }
        }
    }
    t.end();
    Ok(t.tokens)
}

/// Words broken on whitespace and shell punctuation, for the lenient match only.
fn loose_words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| {
        string::is_space(c)
            || matches!(
                c,
                '\'' | '"' | '`' | ';' | '&' | '|' | '(' | ')' | '<' | '>' | '{' | '}' | '$' | '=' | '\\'
            )
    })
    .filter(|w| !w.is_empty())
    .map(str::to_owned)
}

/// A program word by name: `/usr/bin/git` and `git.exe` are both `git`.
pub fn program_name(word: &str) -> String {
    let base = word.rsplit(['\\', '/']).next().unwrap_or(word);
    let stem = match base.len().checked_sub(4).and_then(|at| base.split_at_checked(at)) {
        Some((stem, ext))
            if [".exe", ".cmd", ".bat", ".com"]
                .iter()
                .any(|e| ext.eq_ignore_ascii_case(e)) =>
        {
            stem
        }
        _ => base,
    };
    stem.to_lowercase()
}

/// `2>&1` and the like: moves output between streams, touches no file.
fn duplicates_stream(text: &str) -> bool {
    let rest = text.trim_start_matches(|c: char| c.is_ascii_digit()).as_bytes();
    matches!(rest, [b'<' | b'>', b'&', d] if d.is_ascii_digit())
}

/// `NAME=` at the start of a word.
fn assigns_environment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn part_of(tokens: &[Token]) -> Option<CommandPart> {
    if tokens.is_empty() {
        return None;
    }
    let mut words: Vec<String> = Vec::new();
    let mut unsure: Option<Cow<'static, str>> = None;
    let mut skip_target = false;
    let mut leading = true;
    let mut doubt = |why: Cow<'static, str>| {
        unsure.get_or_insert(why);
    };
    for tok in tokens {
        if tok.redirect {
            if !duplicates_stream(&tok.text) {
                doubt("a redirection".into());
                skip_target = true;
            }
            continue;
        }
        if skip_target {
            skip_target = false;
            continue;
        }
        if leading && assigns_environment(&tok.text) {
            doubt("an environment assignment".into());
            continue;
        }
        leading = false;
        if tok.expands {
            doubt("a variable, glob or expansion".into());
        }
        words.push(tok.text.clone());
    }
    if skip_target {
        doubt("a redirection".into());
    }
    let loose: Vec<String> = tokens
        .iter()
        .filter(|t| !t.redirect)
        .flat_map(|t| loose_words(&t.text))
        .collect();
    if let Some(program) = words.first()
        && WRAPPERS.contains(&program_name(program).as_str())
    {
        doubt(format!("a wrapper ({program})").into());
    }
    (!words.is_empty() || !loose.is_empty()).then_some(CommandPart { words, loose, unsure })
}

/// Read a command line into its simple commands.
pub fn parse_command(text: &str) -> ParsedCommand {
    match tokenize(text) {
        Err(refused) => ParsedCommand {
            parts: vec![CommandPart {
                words: vec![],
                loose: loose_words(text).collect(),
                unsure: Some(refused.into()),
            }],
            unreadable: Some(refused),
        },
        Ok(tokens) => ParsedCommand {
            parts: tokens.split(|t| t.op).filter_map(part_of).collect(),
            unreadable: None,
        },
    }
}

/// A rule's `command` as words, with a final bare `*` meaning "any further words".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPattern {
    pub words: Vec<String>,
    pub rest: bool,
}

/// Read a rule's `command`. `None` when it names no program, holds an operator, or uses `*`
/// anywhere but as the last word.
pub fn parse_command_pattern(text: &str) -> Option<CommandPattern> {
    let mut tokens = tokenize(text).ok()?;
    if tokens.iter().any(|t| t.op || t.redirect) {
        return None;
    }
    let rest = tokens.pop_if(|last| last.text == "*" && last.expands).is_some();
    if tokens.is_empty() || tokens.iter().any(|t| t.expands) {
        return None;
    }
    Some(CommandPattern {
        words: tokens.into_iter().map(|t| t.text).collect(),
        rest,
    })
}

/// The lenient match a deny or ask uses: the program by name, then the rest in order.
pub fn command_catches(pattern: &CommandPattern, part: &CommandPart) -> bool {
    let Some((program, want)) = pattern.words.split_first() else {
        return false;
    };
    let program = program_name(program);
    part.loose
        .iter()
        .enumerate()
        .filter(|(_, word)| program_name(word) == program)
        .any(|(start, _)| {
            let mut want = want.iter().peekable();
            for word in &part.loose[start + 1..] {
                want.next_if(|w| *w == word);
            }
            want.peek().is_none()
        })
}

/// Whether a part decides nothing by itself (`cd dir`).
pub fn neutral_part(part: &CommandPart) -> bool {
    part.unsure.is_none()
        && part.words.len() <= 2
        && part
            .words
            .first()
            .is_some_and(|w| NEUTRAL.contains(&program_name(w).as_str()))
}

/// The command text of a tool call: `rawInput.command` when the agent sent one (a string, or an
/// argv array — `["bash", "-lc", script]` is read as the script), else the title with any
/// surrounding backticks removed. `None` when there is no text.
pub fn command_text_of(title: Option<&str>, raw_input: Option<&Value>) -> Option<String> {
    match raw_input.and_then(Value::as_object).and_then(|raw| raw.get("command")) {
        Some(Value::String(cmd)) if !string::trim(cmd).is_empty() => return Some(cmd.clone()),
        Some(Value::Array(argv)) if !argv.is_empty() => {
            if let Some(argv) = argv.iter().map(Value::as_str).collect::<Option<Vec<_>>>() {
                if let [program, flag, script] = argv[..]
                    && WRAPPERS.contains(&program_name(program).as_str())
                    && script_flag(flag)
                {
                    return Some(script.to_owned());
                }
                return Some(argv.into_iter().map(quote_word).collect::<Vec<_>>().join(" "));
            }
        }
        _ => {}
    }
    let title = string::trim(title.unwrap_or(""));
    if title.is_empty() {
        return None;
    }
    let fenced = title
        .strip_prefix('`')
        .and_then(|t| t.strip_suffix('`'))
        .filter(|t| !t.is_empty() && !t.contains('`'));
    Some(fenced.unwrap_or(title).to_owned())
}

/// `-c`, `-lc`: the shell flag whose argument is a script.
fn script_flag(flag: &str) -> bool {
    flag.strip_prefix('-')
        .and_then(|f| f.strip_suffix('c'))
        .is_some_and(|f| f.bytes().all(|b| b.is_ascii_lowercase()))
}

/// Quote one argv word so that `parse_command` reads it back as exactly that word.
pub fn quote_word(word: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b);
    if !word.is_empty() && word.bytes().all(plain) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Wider command patterns a person may save as a standing deny instead of the exact command
/// (#702), narrowest first: `npm run build` offers `npm run *` and `npm *`. Only for one
/// certain simple command whose program is not a shell or wrapper. Never an allow: see
/// `COMMAND_ALLOW_REFUSED`.
pub fn broader_command_patterns(text: &str) -> Vec<String> {
    let parsed = parse_command(text);
    let mut parts = parsed.parts.iter().filter(|p| !neutral_part(p));
    let (Some(part), None) = (parts.next(), parts.next()) else {
        return vec![];
    };
    if parsed.unreadable.is_some() || part.unsure.is_some() {
        return vec![];
    }
    let [program, sub, further @ ..] = &part.words[..] else {
        return vec![];
    };
    let mut out = Vec::new();
    if !further.is_empty() && !sub.starts_with('-') {
        out.push(format!("{} {} *", quote_word(program), quote_word(sub)));
    }
    out.push(format!("{} *", quote_word(program)));
    out.retain(|p| parse_command_pattern(p).is_some());
    out
}

/// An MCP tool named by its server and tool, kept as two fields so neither can stand in for the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolIdentity {
    pub server: String,
    pub tool: String,
}

/// Who claims an MCP tool: Gemini CLI's call metadata (#1021), or a Codex app-server MCP tool-call
/// elicitation, whose tool name Codex reports and Orrery cannot check (#1155).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpToolClaimSource {
    GeminiCliMeta,
    CodexAppServerElicitation,
}

/// What a call's own metadata says about the MCP tool it runs (#1021). Gemini CLI titles an
/// MCP ask `create_issue(title: x)` and keeps the server and tool only in
/// `_meta["gemini-cli"].mcp`. That metadata is written by the agent and Orrery has no source of
/// its own to check it against, so it is a claim and never authority: it can bring a deny or
/// an ask into play, never an allow, and never a standing grant. `identity` is absent when
/// the metadata says the call is an MCP call but does not name both plainly (a server name
/// may not contain `:`, so `server: tool` reads back one way only). It is never verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolClaim {
    pub source: McpToolClaimSource,
    pub identity: Option<McpToolIdentity>,
}

fn plain_mcp_name(s: Option<&Value>) -> Option<&str> {
    let s = s?.as_str()?;
    (string::trim(s) == s && !s.is_empty() && string::len(s) <= 256 && !s.bytes().any(|b| b <= 0x1f || b == 0x7f))
        .then_some(s)
}

/// The MCP tool a call's `_meta` claims to run, or `None` when it makes no such claim.
pub fn mcp_tool_claim_of(meta: Option<&Value>) -> Option<McpToolClaim> {
    let mcp = meta?.as_object()?.get("gemini-cli")?.as_object()?.get("mcp")?;
    let name = |field: &str| plain_mcp_name(mcp.as_object().and_then(|m| m.get(field)));
    let identity = match (name("server_name").filter(|s| !s.contains(':')), name("tool_name")) {
        (Some(server), Some(tool)) => Some(McpToolIdentity {
            server: server.to_owned(),
            tool: tool.to_owned(),
        }),
        _ => None,
    };
    Some(McpToolClaim {
        source: McpToolClaimSource::GeminiCliMeta,
        identity,
    })
}

/// `server: tool`, the form a title rule names an MCP tool by (as the Claude adapter titles one).
pub fn mcp_tool_title(identity: &McpToolIdentity) -> String {
    format!("{}: {}", identity.server, identity.tool)
}
