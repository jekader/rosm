//! `opening_hours` syntax: a hand port of the grammar of Simon Poole's
//! OpeningHoursParser (the library JOSM's `OpeningHourTest` uses), per
//! ADR-012 ("opening_hours: hand-port the Java grammar").
//!
//! The parser is a recursive-descent translation of the JavaCC grammar in
//! `OpeningHoursParser.jj`. It builds the same rule structure and renders it
//! back to a canonical string (`Util.rulesToOpeningHoursString`), which the
//! validator uses both to decide whether a value can be prettified and to
//! offer the prettified value as a fix.
//!
//! Supported: rules separated by `;`, additive `,` and fallback `||`;
//! comments; year/week/date selectors (months, days, weekdays, `easter`,
//! nth weekdays, offsets); holidays (`PH`, `SH`); weekday selectors with
//! occurrences; time spans with `am`/`pm`, variable times (`sunrise`,
//! `(sunrise+01:00)`), intervals, open ends, `24/7` and the `open`/`closed`/
//! `off`/`unknown` modifiers. Strict-mode diagnostics mirror the library's
//! English messages where they are simple (hours without minutes, invalid
//! minutes, three-character weekdays, `to` instead of `-`).

use std::fmt;

/// One parsed rule.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rule {
    comment: Option<String>,
    twentyfourseven: bool,
    years: Vec<String>,
    weeks: Vec<String>,
    dates: Vec<String>,
    holidays: Vec<Holiday>,
    days: Vec<WeekDayRange>,
    times: Vec<TimeSpan>,
    modifier: Option<String>,
    additive: bool,
    fallback: bool,
    colon_for_clarification: bool,
}

impl Rule {
    /// True when nothing at all was parsed (the Java `Rule#isEmpty`).
    pub fn is_empty(&self) -> bool {
        self.comment.is_none()
            && !self.twentyfourseven
            && self.years.is_empty()
            && self.weeks.is_empty()
            && self.dates.is_empty()
            && self.holidays.is_empty()
            && self.days.is_empty()
            && self.times.is_empty()
            && self.modifier.is_none()
    }

    pub fn is_additive(&self) -> bool {
        self.additive
    }

    pub fn is_fallback(&self) -> bool {
        self.fallback
    }

    fn render(&self) -> String {
        let mut out = String::new();
        if let Some(comment) = &self.comment {
            out.push('"');
            out.push_str(comment);
            out.push_str("\":");
        }
        if self.twentyfourseven {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str("24/7");
        } else {
            push_strings(&mut out, true, "", &self.years);
            push_strings(&mut out, true, "week ", &self.weeks);
            push_strings(&mut out, true, "", &self.dates);
            if self.colon_for_clarification {
                out.push(':');
            }
            let mut add_space = true;
            if !self.holidays.is_empty() {
                let plain: Vec<String> = self
                    .holidays
                    .iter()
                    .filter(|holiday| !holiday.use_as_weekday)
                    .map(Holiday::render)
                    .collect();
                if !plain.is_empty() {
                    let empty = out.is_empty();
                    push_strings(&mut out, empty, "", &plain);
                }
                let before: Vec<String> = self
                    .holidays
                    .iter()
                    .filter(|holiday| holiday.use_as_weekday && !holiday.after_weekdays)
                    .map(Holiday::render)
                    .collect();
                if !before.is_empty() {
                    let empty = out.is_empty();
                    push_strings(&mut out, empty, "", &before);
                    if !self.days.is_empty() {
                        out.push(',');
                        add_space = false;
                    }
                }
            }
            let days: Vec<String> = self.days.iter().map(WeekDayRange::render).collect();
            push_strings(&mut out, add_space, "", &days);
            if !self.holidays.is_empty() {
                let after: Vec<String> = self
                    .holidays
                    .iter()
                    .filter(|holiday| holiday.after_weekdays)
                    .map(Holiday::render)
                    .collect();
                if !after.is_empty() {
                    if !self.days.is_empty() {
                        out.push(',');
                        add_space = false;
                    }
                    push_strings(&mut out, add_space, "", &after);
                }
            }
            let times: Vec<String> = self.times.iter().map(TimeSpan::render).collect();
            push_strings(&mut out, true, "", &times);
        }
        if let Some(modifier) = &self.modifier {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(modifier);
        }
        out
    }
}

fn push_strings(out: &mut String, add_space: bool, prefix: &str, list: &[String]) {
    if list.is_empty() {
        return;
    }
    if add_space && !out.is_empty() {
        out.push(' ');
    }
    out.push_str(prefix);
    for (index, item) in list.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(item);
    }
}

/// A `PH`/`SH` holiday selector.
#[derive(Clone, Debug, Default, PartialEq)]
struct Holiday {
    kind: String,
    offset: i32,
    use_as_weekday: bool,
    after_weekdays: bool,
}

impl Holiday {
    fn render(&self) -> String {
        let mut out = self.kind.clone();
        if self.offset != 0 {
            out.push_str(if self.offset > 0 { " +" } else { " -" });
            out.push_str(&self.offset.unsigned_abs().to_string());
            out.push_str(" day");
            if self.offset.unsigned_abs() > 1 {
                out.push('s');
            }
        }
        out
    }
}

/// A `Mo-Fr`, `Mo[1,3]` or `Mo +2 days` selector.
#[derive(Clone, Debug, Default, PartialEq)]
struct WeekDayRange {
    start: String,
    end: Option<String>,
    nths: Vec<String>,
    offset: i32,
}

impl WeekDayRange {
    fn render(&self) -> String {
        let mut out = self.start.clone();
        if let Some(end) = &self.end {
            out.push('-');
            out.push_str(end);
        } else if !self.nths.is_empty() {
            out.push('[');
            out.push_str(&self.nths.join(","));
            out.push(']');
            if self.offset != 0 {
                out.push_str(if self.offset > 0 { " +" } else { " -" });
                out.push_str(&self.offset.unsigned_abs().to_string());
                out.push_str(" day");
                if self.offset.unsigned_abs() > 1 {
                    out.push('s');
                }
            }
        }
        out
    }
}

/// One time span, with either numeric or variable (`sunrise`) ends.
#[derive(Clone, Debug, Default, PartialEq)]
struct TimeSpan {
    start: Option<i32>,
    start_event: Option<String>,
    end: Option<i32>,
    end_event: Option<String>,
    open_ended: bool,
    interval: i32,
}

impl TimeSpan {
    fn render(&self) -> String {
        let mut out = String::new();
        match &self.start_event {
            Some(event) => out.push_str(event),
            None => out.push_str(&format_time(self.start.unwrap_or(0))),
        }
        if let Some(event) = &self.end_event {
            out.push('-');
            out.push_str(event);
        } else if let Some(end) = self.end {
            out.push('-');
            // Like JOSM: print the end as a normal time when the span is
            // shorter than a day.
            let start = self.start.unwrap_or(0);
            let shown = if self.start.is_some() && end - start < 24 * 60 && end > 24 * 60 {
                end - 24 * 60
            } else {
                end
            };
            out.push_str(&format_time(shown));
        }
        if self.open_ended {
            out.push('+');
        }
        if self.interval != 0 {
            out.push('/');
            out.push_str(&format_time(self.interval));
        }
        out
    }
}

fn format_time(minutes: i32) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// A parse failure: every distinct message the parser collected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpeningHoursError {
    pub messages: Vec<String>,
}

impl fmt::Display for OpeningHoursError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.messages.join("; "))
    }
}

impl std::error::Error for OpeningHoursError {}

/// Parses in the library's default (lax) mode.
pub fn parse(value: &str) -> Result<Vec<Rule>, OpeningHoursError> {
    parse_with(value, false, false)
}

/// Parses in strict mode, which reports non-canonical but accepted values
/// (three-character weekdays, `.` minutes, missing minutes...).
pub fn parse_strict(value: &str) -> Result<Vec<Rule>, OpeningHoursError> {
    parse_with(value, true, false)
}

fn parse_with(
    value: &str,
    strict: bool,
    strict_time: bool,
) -> Result<Vec<Rule>, OpeningHoursError> {
    let tokens = tokenize(value);
    let mut parser = Parser {
        tokens,
        pos: 0,
        strict,
        strict_time,
        issues: Vec::new(),
    };
    let rules = parser.parse_rules();
    if !parser.issues.is_empty() {
        let mut messages = parser.issues;
        messages.dedup();
        return Err(OpeningHoursError { messages });
    }
    Ok(rules)
}

/// Renders rules back to an `opening_hours` string (`Util.rulesToOpeningHoursString`).
pub fn rules_to_string(rules: &[Rule]) -> String {
    let mut out = String::new();
    let mut first = true;
    for rule in rules {
        if rule.is_empty() {
            continue;
        }
        if !first {
            if rule.additive {
                out.push_str(", ");
            } else if rule.fallback {
                out.push_str(" || ");
            } else {
                out.push_str("; ");
            }
        } else {
            first = false;
        }
        out.push_str(&rule.render());
    }
    out
}

/// Parses and renders; `None` when the value has a syntax error.
pub fn prettify(value: &str) -> Option<String> {
    parse(value).ok().map(|rules| rules_to_string(&rules))
}

// ---------------------------------------------------------------------------
// Tokens
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Number,
    Comma,
    Semicolon,
    Colon,
    Plus,
    Hyphen,
    Slash,
    Stop,
    H,
    BracketLeft,
    BracketRight,
    LeftParen,
    RightParen,
    Fallback,
    Always,
    Days,
    Week,
    Weekday,
    Weekday3,
    WeekdayDe,
    Month,
    Holiday,
    Event,
    VarDate,
    Modifier,
    Am,
    Pm,
    To,
    Comment,
    Unexpected,
    Eof,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Token {
    kind: Kind,
    text: String,
    line: usize,
    column: usize,
    space_before: bool,
}

fn tokenize(input: &str) -> Vec<Token> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut line = 1;
    let mut column = 1;
    let mut space_before = false;
    while index < chars.len() {
        let c = chars[index];
        if c.is_whitespace() {
            space_before = true;
            advance_char(c, &mut line, &mut column);
            index += 1;
            continue;
        }
        let start_line = line;
        let start_column = column;
        let push = |tokens: &mut Vec<Token>, kind: Kind, text: String| {
            tokens.push(Token {
                kind,
                text,
                line: start_line,
                column: start_column,
                space_before,
            });
        };
        match c {
            ',' | ';' | ':' | '+' | '/' | '.' | '[' | ']' | '(' | ')' => {
                let kind = match c {
                    ',' => Kind::Comma,
                    ';' => Kind::Semicolon,
                    ':' => Kind::Colon,
                    '+' => Kind::Plus,
                    '/' => Kind::Slash,
                    '.' => Kind::Stop,
                    '[' => Kind::BracketLeft,
                    ']' => Kind::BracketRight,
                    '(' => Kind::LeftParen,
                    _ => Kind::RightParen,
                };
                push(&mut tokens, kind, c.to_string());
                advance_char(c, &mut line, &mut column);
                index += 1;
            }
            '-' | '\u{2013}' | '\u{2014}' => {
                push(&mut tokens, Kind::Hyphen, "-".to_owned());
                advance_char(c, &mut line, &mut column);
                index += 1;
            }
            '"' => {
                advance_char(c, &mut line, &mut column);
                index += 1;
                let mut comment = String::new();
                let mut closed = false;
                while index < chars.len() {
                    let ch = chars[index];
                    advance_char(ch, &mut line, &mut column);
                    index += 1;
                    if ch == '"' {
                        closed = true;
                        break;
                    }
                    comment.push(ch);
                }
                if closed {
                    push(&mut tokens, Kind::Comment, comment);
                } else {
                    push(&mut tokens, Kind::Unexpected, format!("\"{comment}"));
                }
            }
            c if c.is_ascii_digit() => {
                let start = index;
                while index < chars.len() && chars[index].is_ascii_digit() {
                    advance_char(chars[index], &mut line, &mut column);
                    index += 1;
                }
                let text: String = chars[start..index].iter().collect();
                if text == "24"
                    && chars.get(index) == Some(&'/')
                    && chars.get(index + 1) == Some(&'7')
                {
                    // The ALWAYS token is longer than NUMBER SLASH NUMBER.
                    advance_char('/', &mut line, &mut column);
                    advance_char('7', &mut line, &mut column);
                    index += 2;
                    push(&mut tokens, Kind::Always, "24/7".to_owned());
                } else {
                    push(&mut tokens, Kind::Number, text);
                }
            }
            '|' => {
                if chars.get(index + 1) == Some(&'|') {
                    advance_char('|', &mut line, &mut column);
                    advance_char('|', &mut line, &mut column);
                    index += 2;
                    push(&mut tokens, Kind::Fallback, "||".to_owned());
                } else {
                    advance_char('|', &mut line, &mut column);
                    index += 1;
                    push(&mut tokens, Kind::Unexpected, "|".to_owned());
                }
            }
            c if c.is_alphabetic() => {
                let start = index;
                while index < chars.len() && chars[index].is_alphabetic() {
                    index += 1;
                }
                let mut word: String = chars[start..index].iter().collect();
                let lower = word.to_lowercase();
                // "a.m"/"p.m" spans a stop token; consume it here.
                if (lower == "a" || lower == "p") && chars.get(index) == Some(&'.') {
                    let mut look = index + 1;
                    if chars.get(look) == Some(&'m') || chars.get(look) == Some(&'M') {
                        look += 1;
                        if chars.get(look) == Some(&'.') {
                            look += 1;
                        }
                        word.push_str(&chars[index..look].iter().collect::<String>());
                        index = look;
                    }
                }
                for ch in &chars[start..index] {
                    advance_char(*ch, &mut line, &mut column);
                }
                let kind = keyword_kind(&word);
                push(&mut tokens, kind, keyword_text(kind, &word));
            }
            other => {
                advance_char(other, &mut line, &mut column);
                index += 1;
                push(&mut tokens, Kind::Unexpected, other.to_string());
            }
        }
        space_before = false;
    }
    tokens.push(Token {
        kind: Kind::Eof,
        text: String::new(),
        line,
        column,
        space_before,
    });
    tokens
}

fn advance_char(c: char, line: &mut usize, column: &mut usize) {
    if c == '\n' {
        *line += 1;
        *column = 1;
    } else {
        *column += 1;
    }
}

fn keyword_kind(word: &str) -> Kind {
    let lower = word.to_lowercase();
    match lower.as_str() {
        "mo" | "tu" | "we" | "th" | "fr" | "sa" | "su" => Kind::Weekday,
        "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun" => Kind::Weekday3,
        "di" | "mi" | "do" | "so" => Kind::WeekdayDe,
        "jan" | "feb" | "mar" | "apr" | "may" | "jun" | "jul" | "aug" | "sep" | "oct" | "nov"
        | "dec" => Kind::Month,
        "ph" | "sh" => Kind::Holiday,
        "sunrise" | "sunset" | "dawn" | "dusk" => Kind::Event,
        "easter" => Kind::VarDate,
        "open" | "closed" | "off" | "unknown" => Kind::Modifier,
        "am" | "a.m" | "a.m." => Kind::Am,
        "pm" | "p.m" | "p.m." => Kind::Pm,
        "to" | "a" | "bis" | "à" | "до" => Kind::To,
        "h" => Kind::H,
        "day" | "days" => Kind::Days,
        "week" => Kind::Week,
        _ => Kind::Unexpected,
    }
}

fn keyword_text(kind: Kind, word: &str) -> String {
    let lower = word.to_lowercase();
    match kind {
        Kind::Weekday | Kind::Weekday3 | Kind::WeekdayDe => match lower.as_str() {
            "di" => "Tu".to_owned(),
            "mi" => "We".to_owned(),
            "do" => "Th".to_owned(),
            "so" => "Su".to_owned(),
            other => {
                let mut chars = other.chars();
                let first = chars.next().unwrap_or('M').to_uppercase().to_string();
                let second = chars.next().unwrap_or('o');
                format!("{first}{}", second.to_lowercase())
            }
        },
        Kind::Month => {
            let mut chars = lower.chars();
            let first = chars.next().unwrap_or('J').to_uppercase().to_string();
            format!("{first}{}", chars.as_str())
        }
        Kind::Holiday => lower.to_uppercase(),
        Kind::Event | Kind::VarDate | Kind::Modifier => lower,
        Kind::Am => "am".to_owned(),
        Kind::Pm => "pm".to_owned(),
        _ => word.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    strict: bool,
    strict_time: bool,
    issues: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Separator {
    Comma,
    Semicolon,
    Fallback,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_n(&self, n: usize) -> &Token {
        &self.tokens[(self.pos + n).min(self.tokens.len() - 1)]
    }

    fn kind(&self) -> Kind {
        self.peek().kind
    }

    fn at_eof(&self) -> bool {
        self.kind() == Kind::Eof
    }

    fn advance(&mut self) -> Token {
        let token = self.peek().clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        token
    }

    fn eat(&mut self, kind: Kind) -> bool {
        if self.kind() == kind {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: Kind, expected: &str) -> Result<Token, ()> {
        if self.kind() == kind {
            Ok(self.advance())
        } else {
            self.issue(format!(
                "Encountered '{}' at line {}, column {}; was expecting {expected}",
                self.peek().text,
                self.peek().line,
                self.peek().column
            ));
            Err(())
        }
    }

    fn issue(&mut self, message: String) {
        if !self.issues.contains(&message) {
            self.issues.push(message);
        }
    }

    fn number_value(&self) -> Option<i32> {
        if self.kind() != Kind::Number {
            return None;
        }
        self.peek().text.parse().ok()
    }

    fn parse_rules(&mut self) -> Vec<Rule> {
        let mut rules = Vec::new();
        let mut separator: Option<Separator> = None;
        loop {
            if self.at_eof() {
                break;
            }
            let start = self.pos;
            match self.parse_rule() {
                Ok(mut rule) => {
                    if self.pos == start {
                        if !self.at_eof() {
                            self.issue(format!(
                                "Unexpected '{}' at line {}, column {}",
                                self.peek().text,
                                self.peek().line,
                                self.peek().column
                            ));
                            self.skip_to_separator();
                        }
                    } else {
                        match separator {
                            Some(Separator::Comma) => rule.additive = true,
                            Some(Separator::Fallback) => rule.fallback = true,
                            _ => {}
                        }
                        rules.push(rule);
                    }
                }
                Err(()) => self.skip_to_separator(),
            }
            separator = match self.kind() {
                Kind::Comma => {
                    self.advance();
                    Some(Separator::Comma)
                }
                Kind::Semicolon => {
                    self.advance();
                    Some(Separator::Semicolon)
                }
                Kind::Fallback => {
                    self.advance();
                    Some(Separator::Fallback)
                }
                Kind::Eof => break,
                _ => {
                    self.issue(format!(
                        "Unexpected '{}' at line {}, column {}",
                        self.peek().text,
                        self.peek().line,
                        self.peek().column
                    ));
                    self.skip_to_separator();
                    match self.kind() {
                        Kind::Comma => {
                            self.advance();
                            Some(Separator::Comma)
                        }
                        Kind::Semicolon => {
                            self.advance();
                            Some(Separator::Semicolon)
                        }
                        Kind::Fallback => {
                            self.advance();
                            Some(Separator::Fallback)
                        }
                        _ => break,
                    }
                }
            };
        }
        rules
    }

    fn skip_to_separator(&mut self) {
        while !matches!(
            self.kind(),
            Kind::Comma | Kind::Semicolon | Kind::Fallback | Kind::Eof
        ) {
            self.advance();
        }
    }

    fn parse_rule(&mut self) -> Result<Rule, ()> {
        let mut rule = Rule::default();
        if self.kind() == Kind::Comment && self.peek_n(1).kind == Kind::Colon {
            rule.comment = Some(self.advance().text);
            self.advance();
        } else {
            if self.starts_year_selector() {
                rule.years = self.parse_year_selector()?;
            }
            if self.kind() == Kind::Week {
                rule.weeks = self.parse_week_selector()?;
            }
            if self.starts_date_selector() {
                rule.dates = self.parse_date_selector()?;
            }
            if self.eat(Kind::Colon) {
                rule.colon_for_clarification = true;
            }
        }
        if self.eat(Kind::Always) {
            if self.strict
                && (!rule.years.is_empty() || !rule.weeks.is_empty() || !rule.dates.is_empty())
            {
                self.issue("24/7 with other selectors".to_owned());
            } else if !rule.years.is_empty() || !rule.weeks.is_empty() || !rule.dates.is_empty() {
                rule.times.push(TimeSpan {
                    start: Some(0),
                    end: Some(24 * 60),
                    ..TimeSpan::default()
                });
            } else {
                rule.twentyfourseven = true;
            }
        } else {
            if self.kind() == Kind::Holiday {
                rule.holidays = self.parse_holiday_sequence()?;
            }
            if self.kind() == Kind::Comma && self.starts_weekday(1) {
                self.advance();
                rule.days = self.parse_weekday_selector()?;
                for holiday in &mut rule.holidays {
                    holiday.use_as_weekday = true;
                }
            } else if self.starts_weekday(0) {
                rule.days = self.parse_weekday_selector()?;
                for holiday in &mut rule.holidays {
                    holiday.use_as_weekday = false;
                }
            }
            while self.kind() == Kind::Comma && self.peek_n(1).kind == Kind::Holiday {
                self.advance();
                let mut more = self.parse_holiday_sequence()?;
                for holiday in &mut more {
                    holiday.use_as_weekday = true;
                    holiday.after_weekdays = true;
                }
                rule.holidays.extend(more);
                while self.kind() == Kind::Comma && self.starts_weekday(1) {
                    self.advance();
                    if self.strict {
                        self.issue("Holiday in weekday range".to_owned());
                    }
                    let days = self.parse_weekday_selector()?;
                    rule.days.extend(days);
                }
            }
            self.eat(Kind::Colon);
            if self.starts_time_selector() {
                rule.times = self.parse_time_selector()?;
            }
        }
        if self.kind() == Kind::Modifier || self.kind() == Kind::Comment {
            let mut modifier = String::new();
            if self.kind() == Kind::Modifier {
                modifier = self.advance().text;
            }
            if self.kind() == Kind::Comment {
                let comment = self.advance().text;
                if !modifier.is_empty() {
                    modifier.push(' ');
                }
                modifier.push('"');
                modifier.push_str(&comment);
                modifier.push('"');
            }
            rule.modifier = Some(modifier);
        }
        Ok(rule)
    }

    fn starts_weekday(&self, offset: usize) -> bool {
        matches!(
            self.peek_n(offset).kind,
            Kind::Weekday | Kind::Weekday3 | Kind::WeekdayDe
        )
    }

    fn starts_year_selector(&self) -> bool {
        if self.kind() != Kind::Number {
            return false;
        }
        let Some(value) = self.number_value() else {
            return false;
        };
        if value < 1900 {
            return false;
        }
        !matches!(self.peek_n(1).kind, Kind::Month | Kind::VarDate)
    }

    fn starts_date_selector(&self) -> bool {
        match self.kind() {
            Kind::Month | Kind::VarDate => true,
            Kind::Number => matches!(self.peek_n(1).kind, Kind::Month | Kind::VarDate),
            _ => false,
        }
    }

    fn starts_time_selector(&self) -> bool {
        match self.kind() {
            Kind::Number => self
                .number_value()
                .is_some_and(|value| (0..=24).contains(&value)),
            Kind::Event => true,
            Kind::LeftParen => self.peek_n(1).kind == Kind::Event,
            _ => false,
        }
    }

    // -- years -------------------------------------------------------------

    fn parse_year_selector(&mut self) -> Result<Vec<String>, ()> {
        let mut out = vec![self.parse_year_range()?];
        while self.kind() == Kind::Comma
            && self.peek_n(1).kind == Kind::Number
            && self
                .peek_n(1)
                .text
                .parse::<i32>()
                .is_ok_and(|value| value >= 1900)
        {
            self.advance();
            out.push(self.parse_year_range()?);
        }
        Ok(out)
    }

    fn parse_year(&mut self) -> Result<u32, ()> {
        let Some(value) = self.number_value() else {
            self.issue("A year is missing".to_owned());
            return Err(());
        };
        if value < 1900 {
            self.issue(format!("{value} is earlier than 1900"));
            return Err(());
        }
        self.advance();
        Ok(value as u32)
    }

    fn parse_year_range(&mut self) -> Result<String, ()> {
        let start = self.parse_year()?;
        let mut out = format!("{start:04}");
        if matches!(self.kind(), Kind::Hyphen | Kind::To) {
            let to = self.kind() == Kind::To;
            self.advance();
            let end = self.parse_year()?;
            if self.strict && to {
                self.issue("`to` instead of `-`".to_owned());
            }
            out.push_str(&format!("-{end:04}"));
            let interval = self.parse_interval()?;
            if interval > 0 {
                out.push_str(&format!("/{interval}"));
            }
        } else if self.eat(Kind::Plus) {
            out.push('+');
        }
        Ok(out)
    }

    // -- weeks -------------------------------------------------------------

    fn parse_week_selector(&mut self) -> Result<Vec<String>, ()> {
        self.expect(Kind::Week, "week")?;
        let mut out = vec![self.parse_week_range()?];
        while self.kind() == Kind::Comma && self.peek_n(1).kind == Kind::Number {
            self.advance();
            out.push(self.parse_week_range()?);
        }
        Ok(out)
    }

    fn parse_week_number(&mut self) -> Result<u32, ()> {
        let Some(value) = self.number_value() else {
            self.issue("A week number is missing".to_owned());
            return Err(());
        };
        if !(1..=54).contains(&value) {
            self.issue(format!("{value} is outside of the 1-53 range"));
            return Err(());
        }
        self.advance();
        Ok(value as u32)
    }

    fn parse_week_range(&mut self) -> Result<String, ()> {
        let start = self.parse_week_number()?;
        let mut out = format!("{start:02}");
        if matches!(self.kind(), Kind::Hyphen | Kind::To) {
            let to = self.kind() == Kind::To;
            self.advance();
            let end = self.parse_week_number()?;
            if self.strict && to {
                self.issue("`to` instead of `-`".to_owned());
            }
            out.push_str(&format!("-{end:02}"));
            let interval = self.parse_interval()?;
            if interval > 0 {
                out.push_str(&format!("/{interval}"));
            }
        }
        Ok(out)
    }

    // -- interval ----------------------------------------------------------

    fn parse_interval(&mut self) -> Result<i32, ()> {
        if !self.eat(Kind::Slash) {
            return Ok(0);
        }
        if self.kind() == Kind::Number
            && self
                .number_value()
                .is_some_and(|value| (0..=24).contains(&value))
            && matches!(self.peek_n(1).kind, Kind::Colon | Kind::Stop | Kind::H)
        {
            let hours = self.parse_hours()?;
            let minutes = self.parse_minutes()?;
            return Ok(hours * 60 + minutes);
        }
        self.parse_positive_number()
    }

    // -- dates -------------------------------------------------------------

    fn parse_date_selector(&mut self) -> Result<Vec<String>, ()> {
        let mut ranges = vec![self.parse_date_range()?];
        let mut last_month = ranges[0].start.month.clone();
        let mut last_year = ranges[0].start.year;
        while self.kind() == Kind::Comma && self.starts_date_after_comma() {
            self.advance();
            let mut range = self.parse_date_range()?;
            let start = &mut range.start;
            if start.var_date.is_none() && start.month.is_none() {
                if self.strict {
                    self.issue("Missing start month".to_owned());
                }
                match last_month.clone() {
                    Some(month) => {
                        start.month = Some(month);
                        start.year = start.year.or(last_year);
                    }
                    None => {
                        self.issue("Missing start month".to_owned());
                        return Err(());
                    }
                }
            } else {
                last_month = start.month.clone();
                last_year = start.year;
            }
            ranges.push(range);
        }
        Ok(ranges.iter().map(DateRange::render).collect())
    }

    fn starts_date_after_comma(&self) -> bool {
        match self.kind() {
            Kind::Month | Kind::VarDate => true,
            Kind::Number => !matches!(self.peek_n(1).kind, Kind::Colon | Kind::Stop | Kind::H),
            _ => false,
        }
    }

    fn parse_date_range(&mut self) -> Result<DateRange, ()> {
        let mut start = self.parse_date_with_offset(false)?;
        if self.strict && start.var_date.is_none() && start.month.is_none() {
            self.issue("Missing month".to_owned());
        }
        let mut range = DateRange {
            start: start.clone(),
            end: None,
            interval: 0,
        };
        if matches!(self.kind(), Kind::Hyphen | Kind::To) {
            let to = self.kind() == Kind::To;
            self.advance();
            let mut end = self.parse_date_with_offset(start.undefined_day())?;
            if self.kind() == Kind::Slash {
                let interval = self.parse_interval()?;
                if start.day.is_none()
                    || end.day.is_none()
                    || start.var_date.is_some()
                    || end.var_date.is_some()
                {
                    self.issue("Interval not allowed here".to_owned());
                }
                range.interval = interval;
            }
            if self.strict && to {
                self.issue("`to` instead of `-`".to_owned());
            }
            if (start.undefined_day() || end.undefined_day())
                && range.interval == 0
                && (!start.undefined_year() || !end.undefined_year())
            {
                if self.strict {
                    self.issue(format!(
                        "Missing month day in date range {} {}",
                        start.render(),
                        end.render()
                    ));
                } else {
                    if start.undefined_day() {
                        start.day = Some(1);
                    }
                    if end.undefined_day() {
                        let year = end.year.unwrap_or(2000);
                        let month = end.month.as_deref().unwrap_or("Jan");
                        end.day = Some(last_day(year, month));
                    }
                }
            }
            range.start = start;
            range.end = Some(end);
        } else if self.eat(Kind::Plus) {
            start.open_ended = true;
            range.start = start;
        }
        Ok(range)
    }

    fn parse_date_with_offset(&mut self, month_only: bool) -> Result<DateWithOffset, ()> {
        let mut date = DateWithOffset::default();
        if self.kind() == Kind::Number && self.number_value().is_some_and(|value| value >= 1900) {
            date.year = Some(self.parse_year()?);
        }
        let mut parsed = false;
        if self.kind() == Kind::VarDate {
            date.var_date = Some(self.advance().text);
            parsed = true;
        } else if self.kind() == Kind::Month {
            date.month = Some(self.advance().text);
            if self.starts_weekday(0) && self.peek_n(1).kind == Kind::BracketLeft {
                let weekday = self.parse_weekday()?;
                self.expect(Kind::BracketLeft, "[")?;
                let negative = self.eat(Kind::Hyphen);
                let nth = self.parse_one_to_five()?;
                self.expect(Kind::BracketRight, "]")?;
                date.nth_weekday = Some(weekday);
                date.nth = if negative { -nth } else { nth };
            } else if self.kind() == Kind::Number && self.is_day_number() {
                date.day = Some(self.parse_day_number()?);
            }
            parsed = true;
        } else if !month_only && self.kind() == Kind::Number && self.is_day_number() {
            date.day = Some(self.parse_day_number()?);
            parsed = true;
        }
        if !parsed {
            self.issue(format!(
                "Unexpected '{}' at line {}, column {}",
                self.peek().text,
                self.peek().line,
                self.peek().column
            ));
            return Err(());
        }
        if matches!(self.kind(), Kind::Hyphen | Kind::Plus) && self.starts_weekday(1) {
            let positive = self.kind() == Kind::Plus;
            self.advance();
            let weekday = self.parse_weekday()?;
            date.week_day_offset = Some((positive, weekday));
        }
        if matches!(self.kind(), Kind::Hyphen | Kind::Plus)
            && self.peek_n(1).kind == Kind::Number
            && self.peek_n(2).kind == Kind::Days
        {
            let positive = self.kind() == Kind::Plus;
            self.advance();
            let number = self.parse_positive_number()?;
            self.expect(Kind::Days, "day(s)")?;
            date.day_offset = number * if positive { 1 } else { -1 };
        }
        Ok(date)
    }

    fn is_day_number(&self) -> bool {
        let Some(value) = self.number_value() else {
            return false;
        };
        if !(1..=31).contains(&value) {
            return false;
        }
        // Not the hour of a time such as 10:30.
        !(matches!(self.peek_n(1).kind, Kind::Colon | Kind::Stop | Kind::H)
            && self.peek_n(2).kind == Kind::Number)
    }

    fn parse_day_number(&mut self) -> Result<u32, ()> {
        let Some(value) = self.number_value() else {
            self.issue("A month day is missing".to_owned());
            return Err(());
        };
        if !(1..=31).contains(&value) {
            self.issue(format!("{value} is not a valid month day number"));
            return Err(());
        }
        if self.strict && self.peek().text.len() != 2 {
            self.issue(format!("{value} is not a valid month day number"));
        }
        self.advance();
        Ok(value as u32)
    }

    // -- holidays ----------------------------------------------------------

    fn parse_holiday_sequence(&mut self) -> Result<Vec<Holiday>, ()> {
        let mut out = vec![self.parse_holiday()?];
        while self.kind() == Kind::Comma && self.peek_n(1).kind == Kind::Holiday {
            self.advance();
            out.push(self.parse_holiday()?);
        }
        Ok(out)
    }

    fn parse_holiday(&mut self) -> Result<Holiday, ()> {
        let token = self.expect(Kind::Holiday, "PH or SH")?;
        let mut holiday = Holiday {
            kind: token.text,
            ..Holiday::default()
        };
        if matches!(self.kind(), Kind::Hyphen | Kind::Plus) {
            let positive = self.kind() == Kind::Plus;
            self.advance();
            let number = self.parse_positive_number()?;
            self.expect(Kind::Days, "day(s)")?;
            holiday.offset = number * if positive { 1 } else { -1 };
        }
        Ok(holiday)
    }

    // -- weekdays ----------------------------------------------------------

    fn parse_weekday_selector(&mut self) -> Result<Vec<WeekDayRange>, ()> {
        let mut out = vec![self.parse_weekday_range()?];
        while self.kind() == Kind::Comma && self.starts_weekday(1) {
            self.advance();
            out.push(self.parse_weekday_range()?);
        }
        Ok(out)
    }

    fn parse_weekday(&mut self) -> Result<String, ()> {
        let token = self.peek().clone();
        match token.kind {
            Kind::Weekday => {
                self.advance();
                Ok(token.text)
            }
            Kind::Weekday3 => {
                if self.strict {
                    self.issue("Three character weekday".to_owned());
                }
                self.advance();
                Ok(token.text)
            }
            Kind::WeekdayDe => {
                if self.strict {
                    self.issue("German weekday abbreviation".to_owned());
                }
                self.advance();
                Ok(token.text)
            }
            _ => {
                self.issue(format!("Expected a weekday, found '{}'", token.text));
                Err(())
            }
        }
    }

    fn parse_weekday_range(&mut self) -> Result<WeekDayRange, ()> {
        let mut range = WeekDayRange {
            start: self.parse_weekday()?,
            ..WeekDayRange::default()
        };
        if matches!(self.kind(), Kind::Hyphen | Kind::To) {
            let to = self.kind() == Kind::To;
            self.advance();
            range.end = Some(self.parse_weekday()?);
            if self.strict && to {
                self.issue("`to` instead of `-`".to_owned());
            }
        } else if self.eat(Kind::BracketLeft) {
            range.nths.push(self.parse_nth()?);
            while self.eat(Kind::Comma) {
                range.nths.push(self.parse_nth()?);
            }
            self.expect(Kind::BracketRight, "]")?;
            if matches!(self.kind(), Kind::Hyphen | Kind::Plus) {
                let positive = self.kind() == Kind::Plus;
                self.advance();
                let number = self.parse_positive_number()?;
                self.expect(Kind::Days, "day(s)")?;
                range.offset = number * if positive { 1 } else { -1 };
            }
        }
        Ok(range)
    }

    fn parse_nth(&mut self) -> Result<String, ()> {
        let checkpoint = self.pos;
        let mut start = None;
        let negative = self.eat(Kind::Hyphen);
        if self.kind() == Kind::Number {
            if let Ok(value) = self.parse_one_to_five() {
                start = Some(if negative { -value } else { value });
            } else {
                self.pos = checkpoint;
            }
        } else {
            self.pos = checkpoint;
        }
        let mut end = None;
        if self.eat(Kind::Hyphen) {
            let negative = self.eat(Kind::Hyphen);
            let value = self.parse_one_to_five()?;
            end = Some(if negative { -value } else { value });
        }
        if start.is_none() && end.is_none() {
            self.issue("Expected an occurrence number".to_owned());
            return Err(());
        }
        let mut out = String::new();
        if let Some(start) = start {
            out.push_str(&start.to_string());
        }
        if let Some(end) = end {
            out.push('-');
            out.push_str(&end.to_string());
        }
        Ok(out)
    }

    // -- times -------------------------------------------------------------

    fn parse_time_selector(&mut self) -> Result<Vec<TimeSpan>, ()> {
        let mut out = vec![self.parse_time_span()?];
        while self.kind() == Kind::Comma {
            // A comma can also start the next additive rule; only take it
            // when a time span really follows.
            let checkpoint = self.pos;
            let issues = self.issues.len();
            self.advance();
            match self.parse_time_span() {
                Ok(span) => out.push(span),
                Err(()) => {
                    self.pos = checkpoint;
                    self.issues.truncate(issues);
                    break;
                }
            }
        }
        Ok(out)
    }

    fn parse_time_span(&mut self) -> Result<TimeSpan, ()> {
        let mut span = TimeSpan::default();
        if self.kind() == Kind::Event
            || (self.kind() == Kind::LeftParen && self.peek_n(1).kind == Kind::Event)
        {
            span.start_event = Some(self.parse_variable_time()?);
        } else {
            span.start = Some(self.parse_time()?);
        }
        if self.eat(Kind::Plus) {
            span.open_ended = true;
        } else if matches!(self.kind(), Kind::Hyphen | Kind::To) {
            let to = self.kind() == Kind::To;
            self.advance();
            if self.kind() == Kind::Event
                || (self.kind() == Kind::LeftParen && self.peek_n(1).kind == Kind::Event)
            {
                span.end_event = Some(self.parse_variable_time()?);
            } else {
                let mut end = self.parse_extended_time()?;
                if let Some(start) = span.start
                    && end < start
                {
                    if !self.strict || !self.strict_time {
                        end += 24 * 60;
                    } else {
                        self.issue("End time earlier than start time".to_owned());
                    }
                }
                span.end = Some(end);
            }
            if self.strict && to {
                self.issue("`to` instead of `-`".to_owned());
            }
            if self.eat(Kind::Plus) {
                span.open_ended = true;
            } else {
                span.interval = self.parse_interval()?;
            }
        }
        Ok(span)
    }

    fn parse_hours(&mut self) -> Result<i32, ()> {
        let Some(value) = self.number_value() else {
            self.issue("Expected an hour".to_owned());
            return Err(());
        };
        if !(0..=24).contains(&value) {
            self.issue(format!("{value} is not a valid hour"));
            return Err(());
        }
        self.advance();
        Ok(value)
    }

    fn starts_minutes(&self) -> bool {
        if !matches!(self.kind(), Kind::Colon | Kind::Stop | Kind::H) {
            return false;
        }
        match self.peek_n(1).text.parse::<i32>() {
            Ok(value) => {
                (0..=59).contains(&value)
                    && (self.peek_n(1).text.len() >= 2 || self.peek_n(1).text == "0")
            }
            Err(_) => false,
        }
    }

    fn parse_minutes(&mut self) -> Result<i32, ()> {
        let delimiter = self.advance();
        let token = self.peek().clone();
        let Some(value) = token.text.parse::<i32>().ok() else {
            self.issue("Expected minutes".to_owned());
            return Err(());
        };
        if !(0..=59).contains(&value) || (token.text.len() < 2 && token.text != "0") {
            self.issue("Invalid minutes".to_owned());
            return Err(());
        }
        if self.strict
            && (token.text.len() != 2
                || delimiter.kind != Kind::Colon
                || token.space_before
                || delimiter.space_before)
        {
            self.issue("Invalid minutes".to_owned());
        }
        self.advance();
        Ok(value)
    }

    fn parse_ampm(&mut self) -> Option<Kind> {
        match self.kind() {
            Kind::Am | Kind::Pm => {
                let kind = self.kind();
                if self.strict {
                    self.issue(format!("{} found", self.peek().text));
                }
                self.advance();
                Some(kind)
            }
            _ => None,
        }
    }

    fn apply_ampm(result: i32, ampm: Option<Kind>) -> i32 {
        match ampm {
            Some(Kind::Pm) if result < 12 * 60 => result + 12 * 60,
            Some(Kind::Am) if (12 * 60..12 * 60 + 60).contains(&result) => result - 12 * 60,
            _ => result,
        }
    }

    fn parse_time(&mut self) -> Result<i32, ()> {
        let hours = self.parse_hours()?;
        let minutes = if self.starts_minutes() {
            Some(self.parse_minutes()?)
        } else {
            None
        };
        if self.strict && minutes.is_none() {
            self.issue("Hours without minutes".to_owned());
        }
        let ampm = self.parse_ampm();
        let result = hours * 60 + minutes.unwrap_or(0);
        Ok(Self::apply_ampm(result, ampm))
    }

    fn parse_extended_time(&mut self) -> Result<i32, ()> {
        let Some(hours) = self.number_value() else {
            self.issue("Expected an hour".to_owned());
            return Err(());
        };
        if !(0..=48).contains(&hours) {
            self.issue(format!("{hours} is not a valid hour"));
            return Err(());
        }
        self.advance();
        let minutes = if self.starts_minutes() {
            Some(self.parse_minutes()?)
        } else {
            None
        };
        if self.strict && minutes.is_none() {
            self.issue("Hours without minutes".to_owned());
        }
        let ampm = self.parse_ampm();
        let result = hours * 60 + minutes.unwrap_or(0);
        Ok(Self::apply_ampm(result, ampm))
    }

    fn parse_variable_time(&mut self) -> Result<String, ()> {
        if self.kind() == Kind::Event {
            return Ok(self.advance().text);
        }
        self.expect(Kind::LeftParen, "(")?;
        let event = self.expect(Kind::Event, "an event such as sunrise")?.text;
        let positive = if self.eat(Kind::Plus) {
            true
        } else {
            self.expect(Kind::Hyphen, "+ or -")?;
            false
        };
        let offset = self.parse_time()?;
        self.expect(Kind::RightParen, ")")?;
        Ok(format!(
            "({event}{}{})",
            if positive { '+' } else { '-' },
            format_time(offset)
        ))
    }

    // -- small numeric helpers ---------------------------------------------

    fn parse_positive_number(&mut self) -> Result<i32, ()> {
        let Some(value) = self.number_value() else {
            self.issue("Expected a number".to_owned());
            return Err(());
        };
        if value < 1 {
            self.issue(format!("{value} is not a positive number"));
            return Err(());
        }
        self.advance();
        Ok(value)
    }

    fn parse_one_to_five(&mut self) -> Result<i32, ()> {
        let Some(value) = self.number_value() else {
            return Err(());
        };
        if !(1..=5).contains(&value) {
            return Err(());
        }
        self.advance();
        Ok(value)
    }
}

/// A date or date range end (`Jan 31`, `2020 Dec 25`, `easter`, `Jan Su[2]`).
#[derive(Clone, Debug, Default, PartialEq)]
struct DateWithOffset {
    year: Option<u32>,
    month: Option<String>,
    day: Option<u32>,
    nth_weekday: Option<String>,
    nth: i32,
    var_date: Option<String>,
    week_day_offset: Option<(bool, String)>,
    day_offset: i32,
    open_ended: bool,
}

impl DateWithOffset {
    fn undefined_day(&self) -> bool {
        self.day.is_none() && self.nth_weekday.is_none()
    }

    fn undefined_year(&self) -> bool {
        self.year.is_none()
    }

    fn is_undefined(&self) -> bool {
        self.year.is_none()
            && self.month.is_none()
            && self.undefined_day()
            && self.var_date.is_none()
            && self.week_day_offset.is_none()
            && self.day_offset == 0
    }

    fn render(&self) -> String {
        let mut out = String::new();
        if let Some(year) = self.year {
            out.push_str(&format!("{year:04}"));
        }
        if let Some(month) = &self.month {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(month);
        }
        if let Some(weekday) = &self.nth_weekday {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(weekday);
            out.push('[');
            out.push_str(&self.nth.to_string());
            out.push(']');
        }
        if let Some(day) = self.day {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&format!("{day:02}"));
        } else if let Some(var_date) = &self.var_date {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(var_date);
        }
        if let Some((positive, weekday)) = &self.week_day_offset {
            out.push(if *positive { '+' } else { '-' });
            out.push_str(weekday);
        }
        if self.day_offset != 0 {
            out.push_str(if self.day_offset > 0 { " +" } else { " -" });
            out.push_str(&self.day_offset.unsigned_abs().to_string());
            out.push_str(" day");
            if self.day_offset.unsigned_abs() > 1 {
                out.push('s');
            }
        }
        if self.open_ended {
            out.push('+');
        }
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct DateRange {
    start: DateWithOffset,
    end: Option<DateWithOffset>,
    interval: i32,
}

impl DateRange {
    fn render(&self) -> String {
        let mut out = self.start.render();
        if let Some(end) = &self.end
            && !end.is_undefined()
        {
            out.push('-');
            out.push_str(&end.render());
        }
        if self.interval > 0 {
            out.push('/');
            out.push_str(&self.interval.to_string());
        }
        out
    }
}

fn last_day(year: u32, month: &str) -> u32 {
    let month = match month {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        _ => 12,
    };
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) => {
            29
        }
        _ => 28,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pretty(value: &str) -> String {
        prettify(value).unwrap_or_else(|| panic!("{value:?} does not parse: {:?}", parse(value)))
    }

    fn strict_error(value: &str) -> String {
        parse_strict(value).unwrap_err().to_string()
    }

    #[test]
    fn common_values_parse_and_round_trip() {
        for value in [
            "24/7",
            "Mo-Fr 08:30-20:00",
            "Mo-Fr sunrise-sunset",
            "09:00-21:00",
            "Su-Th sunset-24:00,04:00-sunrise; Fr-Sa sunset-sunrise",
            "PH Su 10:00-12:00",
            "SH Mo-Fr 09:33-15:35",
            "PH open \"always open on public holidays\"",
            "SH off",
            "Mo-Fr 13:30,17:45,19:00; Sa 15:00; Su 11:00",
            "\"by appointment\": Mo-Fr 09:00-18:00",
            "Jan 01-Feb 15: Mo-Su 10:00-18:00",
            "week 01-53/2 Mo 10:00-12:00",
            "2020-2025 easter: off",
            "Mo[1,3] 10:00-12:00",
            "Mo-Fr 10:00-12:00 || \"by appointment\"",
            "Dec 24 10:00-12:00,14:00-16:00",
            "(sunrise+01:00)-sunset",
            "Mo-Fr 08:00-12:00,13:00-17:00; PH off",
        ] {
            assert_eq!(pretty(value), value, "{value}");
        }
    }

    #[test]
    fn lax_values_are_prettified() {
        assert_eq!(pretty("Mo-Tue"), "Mo-Tu");
        assert_eq!(pretty("Sa-Su 10.00-20.00"), "Sa-Su 10:00-20:00");
        assert_eq!(pretty("9:00-18:00"), "09:00-18:00");
        assert_eq!(pretty("Mo-Fr 13:30, 17:45"), "Mo-Fr 13:30,17:45");
        assert_eq!(pretty("mo-fr"), "Mo-Fr");
        assert_eq!(pretty("5.00 p.m-11.00 p.m"), "17:00-23:00");
        assert_eq!(
            pretty("Mo-Fr 0:00-0:30,4:00-00:30; Sa,Su,PH 0:00-24:00"),
            "Mo-Fr 00:00-00:30,04:00-00:30; Sa,Su,PH 00:00-24:00"
        );
        assert_eq!(pretty("week 1-5"), "week 01-05");
    }

    #[test]
    fn strict_mode_reports_non_canonical_values() {
        assert!(strict_error("Mo-Tue").contains("Three character weekday"));
        assert!(strict_error("Sa-Su 10.00-20.00").contains("Invalid minutes"));
        assert!(strict_error("Mo,Tu 04-17").contains("Hours without minutes"));
        assert!(strict_error("Mon-Thu 12-18").contains("Hours without minutes"));
        assert!(strict_error("Mo-Fr 10:00 to 12:00").contains("`to` instead of `-`"));
        assert!(parse_strict("Mo-Fr 08:30-20:00").is_ok());
        assert!(parse_strict("24/7").is_ok());
    }

    #[test]
    fn malformed_values_are_errors() {
        for value in [
            ".",
            "badtext",
            "automatic",
            "daily",
            "Mo-Fr 99:00",
            "10:70-12:00",
        ] {
            assert!(parse(value).is_err(), "{value:?} should not parse");
        }
    }

    #[test]
    fn weekdays_normalize() {
        assert_eq!(pretty("Mon-Fri"), "Mo-Fr");
        assert_eq!(pretty("Di-So"), "Tu-Su");
        assert_eq!(pretty("Mo[1-5]"), "Mo[1-5]");
    }

    #[test]
    fn am_pm_is_converted() {
        assert_eq!(pretty("12:00 pm-01:00 pm"), "12:00-13:00");
        assert_eq!(pretty("12:30 am-01:00 am"), "00:30-01:00");
        assert_eq!(pretty("10:00 a.m.-11:00 a.m."), "10:00-11:00");
    }

    #[test]
    fn times_past_midnight_wrap_for_display() {
        assert_eq!(pretty("22:00-02:00"), "22:00-02:00");
        assert_eq!(pretty("Mo 04:00-00:30"), "Mo 04:00-00:30");
    }

    #[test]
    fn additive_and_fallback_rules_keep_their_separators() {
        let rules = parse("Mo 10:00-12:00, Tu 10:00-12:00; We off || \"closed\"").unwrap();
        assert_eq!(rules.len(), 4);
        assert!(rules[1].is_additive());
        assert!(rules[3].is_fallback());
        assert_eq!(
            rules_to_string(&rules),
            "Mo 10:00-12:00, Tu 10:00-12:00; We off || \"closed\""
        );
    }

    #[test]
    fn holidays_print_in_josms_order() {
        assert_eq!(pretty("PH,Mo-Su 10:00-12:00"), "PH,Mo-Su 10:00-12:00");
        assert_eq!(pretty("Mo-Su,PH 10:00-12:00"), "Mo-Su,PH 10:00-12:00");
        assert_eq!(pretty("PH +1 day 10:00-12:00"), "PH +1 day 10:00-12:00");
        assert_eq!(
            pretty("Mo-Su,PH -2 days 10:00-12:00"),
            "Mo-Su,PH -2 days 10:00-12:00"
        );
    }

    #[test]
    fn years_weeks_and_dates_render_canonically() {
        assert_eq!(pretty("2020"), "2020");
        assert_eq!(pretty("2020-2025/2"), "2020-2025/2");
        assert_eq!(pretty("2020+"), "2020+");
        assert_eq!(pretty("Jan"), "Jan");
        assert_eq!(pretty("Jan-Feb"), "Jan-Feb");
        assert_eq!(pretty("Jan 5"), "Jan 05");
        assert_eq!(pretty("2020 Jan 5"), "2020 Jan 05");
        assert_eq!(pretty("Jan Su[2]"), "Jan Su[2]");
        assert_eq!(pretty("easter"), "easter");
    }

    #[test]
    fn modifiers_and_comments_round_trip() {
        assert_eq!(pretty("off"), "off");
        assert_eq!(pretty("Mo-Fr 10:00-12:00 open"), "Mo-Fr 10:00-12:00 open");
        assert_eq!(
            pretty("Mo-Fr 10:00-12:00 \"by appointment\""),
            "Mo-Fr 10:00-12:00 \"by appointment\""
        );
    }

    #[test]
    fn empty_rules_are_dropped_from_the_rendered_string() {
        let rules = parse("Mo-Fr 10:00-12:00;").unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules_to_string(&rules), "Mo-Fr 10:00-12:00");
    }
}
