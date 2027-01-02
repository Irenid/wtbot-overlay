//! Full bounded Dagor Engine text `.blk` parser for local War Thunder config/profile files.
//!
//! Pure `#![forbid(unsafe_code)]`, zero external dependencies, strict nesting & node caps.
//! Handles the complete War Thunder text `.blk` syntax used across `Saves/lastlogin.blk`,
//! `Saves/<uid>/production/{global,machine,storage}.blk`, and `config.blk`:
//! - Optional UTF-8 BOM (`\u{feff}`)
//! - Line comments (`// ...`) and block comments (`/* ... */`) outside string literals
//! - Double-quoted (`"..."`) and single-quoted (`'...'`) strings with both `\` and Dagor `~` escapes
//! - Quoted and unquoted block/parameter identifiers (including numeric/dotted keys such as
//!   `82922922.production`, `"statistic:new_player_tutorial_choice"`, and `3:i=1`)
//! - Typed (`key:t="val"`, `key:i=0`, `key:i64=82922922`, `key:b=yes`, `key:p3=472, -1, -1`)
//!   and untyped (`key=val`) parameters separated by newlines or `;`
//! - Multi-line, single-line (`block{ a:i=1; b:t="x" }`), and empty (`block{}`) nested blocks
//! - `include "..."` directives (safely skipped without corrupting sibling blocks)

/// Maximum block nesting depth accepted by [`BlkBlock::parse`].
pub const MAX_BLK_DEPTH: usize = 64;
/// Maximum total AST nodes (blocks + parameters) parsed from a single `.blk` file.
pub const MAX_BLK_NODES: usize = 131_072;

/// A single key/value parameter inside a [`BlkBlock`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlkParam {
    pub key: String,
    pub value_type: Option<String>,
    pub value: String,
}

/// A parsed Dagor text `.blk` block (the file itself is represented as the anonymous root block).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlkBlock {
    pub name: String,
    pub params: Vec<BlkParam>,
    pub children: Vec<BlkBlock>,
}

impl BlkBlock {
    /// Parses a Dagor text `.blk` document into a bounded block tree.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut parser = BlkParser {
            src: stripped,
            pos: 0,
            node_count: 0,
        };
        let mut root = Self::default();
        parser.parse_block_body(&mut root, 0);
        root
    }

    /// Returns the first direct child block matching `name` ASCII case-insensitively.
    #[must_use]
    pub fn find_block_ci(&self, name: &str) -> Option<&Self> {
        self.children
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
    }

    /// Iterates direct child blocks matching `name` ASCII case-insensitively.
    pub fn blocks_ci<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Self> {
        self.children
            .iter()
            .filter(move |c| c.name.eq_ignore_ascii_case(name))
    }

    /// Walks a sequence of nested child block names ASCII case-insensitively.
    #[must_use]
    pub fn find_path_ci(&self, path: &[&str]) -> Option<&Self> {
        let mut cur = self;
        for seg in path {
            cur = cur.find_block_ci(seg)?;
        }
        Some(cur)
    }

    /// Iterates all direct parameters matching `key` ASCII case-insensitively.
    pub fn params_ci<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a BlkParam> {
        self.params
            .iter()
            .filter(move |p| p.key.eq_ignore_ascii_case(key))
    }

    /// Returns the last direct parameter matching `key` ASCII case-insensitively
    /// (Dagor `.blk` last-write-wins semantics for scalar keys).
    #[must_use]
    pub fn last_param_ci(&self, key: &str) -> Option<&BlkParam> {
        self.params
            .iter()
            .rev()
            .find(|p| p.key.eq_ignore_ascii_case(key))
    }

    /// Returns the last direct parameter value as `&str`.
    #[must_use]
    pub fn get_str_ci(&self, key: &str) -> Option<&str> {
        self.last_param_ci(key).map(|p| p.value.as_str())
    }

    /// Returns the last direct parameter value parsed as a Dagor boolean (`yes`/`true`/`1` vs `no`/`false`/`0`).
    #[must_use]
    pub fn get_bool_ci(&self, key: &str) -> Option<bool> {
        parse_blk_bool(self.get_str_ci(key)?)
    }

    /// Returns the last direct parameter value parsed as `i64`.
    #[must_use]
    pub fn get_i64_ci(&self, key: &str) -> Option<i64> {
        self.get_str_ci(key)?.trim().parse::<i64>().ok()
    }

    /// Depth-first pre-order traversal yielding `(ancestor_block_names, block)` for every block.
    pub fn walk<'a, F>(&'a self, mut f: F)
    where
        F: FnMut(&[&'a str], &'a Self),
    {
        let mut path = Vec::new();
        self.walk_inner(&mut path, &mut f);
    }

    fn walk_inner<'a, F>(&'a self, path: &mut Vec<&'a str>, f: &mut F)
    where
        F: FnMut(&[&'a str], &'a Self),
    {
        f(path, self);
        for child in &self.children {
            path.push(child.name.as_str());
            child.walk_inner(path, f);
            path.pop();
        }
    }
}

/// Parses a Dagor `.blk` boolean literal (`yes`/`true`/`1` -> `true`, `no`/`false`/`0` -> `false`).
#[must_use]
pub fn parse_blk_bool(raw: &str) -> Option<bool> {
    let val = raw.trim();
    if val.eq_ignore_ascii_case("yes") || val.eq_ignore_ascii_case("true") || val == "1" {
        Some(true)
    } else if val.eq_ignore_ascii_case("no") || val.eq_ignore_ascii_case("false") || val == "0" {
        Some(false)
    } else {
        None
    }
}

struct BlkParser<'a> {
    src: &'a str,
    pos: usize,
    node_count: usize,
}

impl<'a> BlkParser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn peek2(&self) -> Option<(u8, u8)> {
        let bytes = self.src.as_bytes();
        Some((*bytes.get(self.pos)?, *bytes.get(self.pos + 1)?))
    }

    /// Skips whitespace, `;` statement separators, `//` line comments, and `/* ... */` block comments.
    fn skip_ws_and_comments(&mut self) {
        let bytes = self.src.as_bytes();
        while self.pos < bytes.len() {
            let b = bytes[self.pos];
            if b.is_ascii_whitespace() || b == b';' {
                self.pos += 1;
                continue;
            }
            if b == b'/' && self.pos + 1 < bytes.len() {
                let next = bytes[self.pos + 1];
                if next == b'/' {
                    self.pos += 2;
                    while self.pos < bytes.len() && bytes[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                    continue;
                }
                if next == b'*' {
                    self.pos += 2;
                    while self.pos + 1 < bytes.len() {
                        if bytes[self.pos] == b'*' && bytes[self.pos + 1] == b'/' {
                            self.pos += 2;
                            break;
                        }
                        self.pos += 1;
                    }
                    if self.pos + 1 >= bytes.len() && self.pos < bytes.len() {
                        // Unterminated block comment -> consume to EOF cleanly.
                        self.pos = bytes.len();
                    }
                    continue;
                }
            }
            break;
        }
    }

    /// Skips only horizontal whitespace (`' '`, `'\t'`) and inline `/* ... */` comments.
    fn skip_inline_ws(&mut self) {
        let bytes = self.src.as_bytes();
        while self.pos < bytes.len() {
            let b = bytes[self.pos];
            if b == b' ' || b == b'\t' {
                self.pos += 1;
                continue;
            }
            if b == b'/' && self.pos + 1 < bytes.len() && bytes[self.pos + 1] == b'*' {
                self.pos += 2;
                while self.pos + 1 < bytes.len() {
                    if bytes[self.pos] == b'*' && bytes[self.pos + 1] == b'/' {
                        self.pos += 2;
                        break;
                    }
                    self.pos += 1;
                }
                if self.pos + 1 >= bytes.len() && self.pos < bytes.len() {
                    self.pos = bytes.len();
                }
                continue;
            }
            break;
        }
    }

    fn parse_quoted_string(&mut self) -> String {
        let Some(quote) = self.peek() else {
            return String::new();
        };
        if quote != b'"' && quote != b'\'' {
            return String::new();
        }
        self.pos += 1;
        let mut out = String::new();
        let mut chars = self.rest().char_indices();
        let mut consumed = 0usize;
        while let Some((idx, ch)) = chars.next() {
            consumed = idx + ch.len_utf8();
            if u32::from(ch) == u32::from(quote) {
                break;
            }
            if ch == '\\' || ch == '~' {
                if let Some((n_idx, next_ch)) = chars.next() {
                    consumed = n_idx + next_ch.len_utf8();
                    match next_ch {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        '"' => out.push('"'),
                        '\'' => out.push('\''),
                        '\\' => out.push('\\'),
                        '~' => out.push('~'),
                        other => {
                            if ch == '~' {
                                // Preserve literal `~x` if not a Dagor escape (e.g. paths/nicks).
                                out.push('~');
                            }
                            out.push(other);
                        }
                    }
                    continue;
                }
                out.push(ch);
                break;
            }
            out.push(ch);
        }
        self.pos += consumed;
        out
    }

    fn parse_ident_or_quoted(&mut self) -> Option<String> {
        let b = self.peek()?;
        if b == b'"' || b == b'\'' {
            return Some(self.parse_quoted_string());
        }
        let start = self.pos;
        let bytes = self.src.as_bytes();
        while self.pos < bytes.len() {
            let c = bytes[self.pos];
            if c.is_ascii_whitespace()
                || matches!(c, b':' | b'=' | b'{' | b'}' | b';')
                || (c == b'/'
                    && self.pos + 1 < bytes.len()
                    && matches!(bytes[self.pos + 1], b'/' | b'*'))
            {
                break;
            }
            self.pos += 1;
        }
        if self.pos > start {
            Some(self.src[start..self.pos].to_owned())
        } else {
            None
        }
    }

    fn parse_raw_value(&mut self) -> String {
        self.skip_inline_ws();
        if let Some(b'"' | b'\'') = self.peek() {
            return self.parse_quoted_string();
        }
        let start = self.pos;
        let bytes = self.src.as_bytes();
        let mut bracket_depth: usize = 0;
        while self.pos < bytes.len() {
            let c = bytes[self.pos];
            if c == b'[' {
                bracket_depth += 1;
                self.pos += 1;
                continue;
            }
            if c == b']' {
                bracket_depth = bracket_depth.saturating_sub(1);
                self.pos += 1;
                continue;
            }
            if bracket_depth == 0 {
                if matches!(c, b'\n' | b'\r' | b';' | b'}') {
                    break;
                }
                if c == b'/'
                    && self.pos + 1 < bytes.len()
                    && matches!(bytes[self.pos + 1], b'/' | b'*')
                {
                    break;
                }
            } else if matches!(c, b'\n' | b'\r') {
                break;
            }
            self.pos += 1;
        }
        self.src[start..self.pos].trim().to_owned()
    }

    fn skip_balanced_block(&mut self) {
        let mut depth: usize = 1;
        while self.pos < self.src.len() && depth > 0 {
            match self.peek() {
                Some(b'"' | b'\'') => {
                    let _ = self.parse_quoted_string();
                }
                Some(b'/') if matches!(self.peek2(), Some((b'/', b'/' | b'*'))) => {
                    self.skip_ws_and_comments();
                }
                Some(b'{') => {
                    depth += 1;
                    self.pos += 1;
                }
                Some(b'}') => {
                    depth -= 1;
                    self.pos += 1;
                }
                Some(_) => {
                    self.pos += 1;
                }
                None => break,
            }
        }
    }

    fn skip_to_statement_end(&mut self) {
        let bytes = self.src.as_bytes();
        while self.pos < bytes.len() {
            let c = bytes[self.pos];
            if matches!(c, b'\n' | b'\r' | b';') {
                self.pos += 1;
                break;
            }
            if c == b'}' {
                break;
            }
            if c == b'"' || c == b'\'' {
                let _ = self.parse_quoted_string();
                continue;
            }
            self.pos += 1;
        }
    }

    fn parse_block_body(&mut self, block: &mut BlkBlock, depth: usize) {
        loop {
            self.skip_ws_and_comments();
            let Some(b) = self.peek() else {
                break;
            };
            if b == b'}' {
                self.pos += 1;
                if depth > 0 {
                    break;
                }
                // Stray `}` at root level -> skip safely and continue.
                continue;
            }
            if b == b'{' {
                // Anonymous nested block -> skip safely without hanging.
                self.pos += 1;
                self.skip_balanced_block();
                continue;
            }

            let before = self.pos;
            let Some(name) = self.parse_ident_or_quoted() else {
                self.pos = before.saturating_add(1).min(self.src.len());
                continue;
            };

            // Skip Dagor `include "path.blk"` directives cleanly.
            if name.eq_ignore_ascii_case("include") {
                self.skip_inline_ws();
                if matches!(self.peek(), Some(b'"' | b'\'')) {
                    let _ = self.parse_quoted_string();
                    continue;
                }
            }

            self.skip_ws_and_comments();
            match self.peek() {
                Some(b'{') => {
                    self.pos += 1;
                    if depth >= MAX_BLK_DEPTH || self.node_count >= MAX_BLK_NODES {
                        self.skip_balanced_block();
                    } else {
                        self.node_count += 1;
                        let mut child = BlkBlock {
                            name,
                            params: Vec::new(),
                            children: Vec::new(),
                        };
                        self.parse_block_body(&mut child, depth + 1);
                        block.children.push(child);
                    }
                }
                Some(b':') => {
                    self.pos += 1;
                    let value_type = self.parse_ident_or_quoted();
                    self.skip_inline_ws();
                    if self.peek() == Some(b'=') {
                        self.pos += 1;
                        let value = self.parse_raw_value();
                        if self.node_count < MAX_BLK_NODES {
                            self.node_count += 1;
                            block.params.push(BlkParam {
                                key: name,
                                value_type,
                                value,
                            });
                        }
                    } else {
                        self.skip_to_statement_end();
                    }
                }
                Some(b'=') => {
                    self.pos += 1;
                    let value = self.parse_raw_value();
                    if self.node_count < MAX_BLK_NODES {
                        self.node_count += 1;
                        block.params.push(BlkParam {
                            key: name,
                            value_type: None,
                            value,
                        });
                    }
                }
                _ => {
                    if self.pos == before {
                        self.pos = before.saturating_add(1).min(self.src.len());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_war_thunder_blk_constructs_bom_comments_and_inline_blocks() {
        let doc = "\u{feff}version:i=57257 // trailing comment\r\n\
/* block comment { ignored:t=\"x\" } */\r\n\
include \"common.blk\"\r\n\
content{\r\n\
  profile{\r\n\
    countryId2:i=3\r\n\
    warpoints_stat{}\r\n\
    accounts{\r\n\
      82922922.production{\r\n\
        selected_random_battle:t=\"clan_battles_2_e\" // active mode\r\n\
        \"statistic:new_player_tutorial_choice\":b=yes; battle_type:i=0\r\n\
        inline_blk{ a:t=\"hello \\\"world\\\" // not comment\"; b:p3=472, -1, -1 }\r\n\
      }\r\n\
    }\r\n\
  }\r\n\
}\r\n";

        let root = BlkBlock::parse(doc);
        assert_eq!(root.get_i64_ci("version"), Some(57257));
        let profile = root
            .find_path_ci(&["content", "profile"])
            .expect("profile block");
        assert_eq!(profile.get_i64_ci("countryId2"), Some(3));
        assert!(profile.find_block_ci("warpoints_stat").is_some());

        let acct = profile
            .find_path_ci(&["accounts", "82922922.production"])
            .expect("account block");
        assert_eq!(
            acct.get_str_ci("selected_random_battle"),
            Some("clan_battles_2_e")
        );
        assert_eq!(
            acct.get_bool_ci("statistic:new_player_tutorial_choice"),
            Some(true)
        );
        assert_eq!(acct.get_i64_ci("battle_type"), Some(0));

        let inline = acct.find_block_ci("inline_blk").expect("inline block");
        assert_eq!(
            inline.get_str_ci("a"),
            Some("hello \"world\" // not comment")
        );
        assert_eq!(inline.get_str_ci("b"), Some("472, -1, -1"));
    }

    #[test]
    fn enforces_depth_cap_and_survives_malformed_input_without_panicking() {
        let mut deeply_nested = String::new();
        for _ in 0..120 {
            deeply_nested.push_str("a{");
        }
        deeply_nested.push_str("x:i=1");
        for _ in 0..120 {
            deeply_nested.push('}');
        }
        let parsed = BlkBlock::parse(&deeply_nested);
        assert_eq!(parsed.children.len(), 1);

        // Unterminated strings, comments, stray braces must terminate cleanly.
        let hostile = "}}} key:t=\"unterminated /* comment { { \n another:i=42 /* unclosed";
        let _ = BlkBlock::parse(hostile);
    }
}
