//! Hand-port of `ch.poole.openinghoursparser` (OpeningHoursParser 0.29.0), the
//! opening_hours syntax parser JOSM's `OpeningHourTest` uses.
//!
//! The original is a JavaCC grammar (`OpeningHoursParser.jj`). This port is a
//! recursive-descent parser over the same token set, with the same token images,
//! transformations (weekday capitalization, German weekday mapping, ...), model classes
//! and `toString()` prettifier output. Error messages follow JavaCC's
//! `OpeningHoursParseException` formatting (encountered token, expected token
//! sequences, line/column), localized to English or German.

use std::fmt;

// ---------------------------------------------------------------------------------------
// Tokens
// ---------------------------------------------------------------------------------------

/// Token kinds with the same ordinal as JavaCC's `tokenImage` indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
#[allow(dead_code)] // DIGIT is shadowed by NUMBER, like JavaCC's declared tokens.
pub enum Kind {
    Eof = 0,
    Ws = 1,
    Comma = 2,
    Semicolon = 3,
    Colon = 4,
    Plus = 5,
    Hyphen = 6,
    Slash = 7,
    Stop = 8,
    H = 9,
    BracketLeft = 10,
    BracketRight = 11,
    Quote = 12,
    EndQuote = 13,
    Char = 14,
    Number = 15,
    Digit = 16,
    FallbackSeparator = 17,
    Always = 18,
    Days = 19,
    Week = 20,
    Weekday = 21,
    Weekday3 = 22,
    WeekdayDe = 23,
    Month = 24,
    Holidays = 25,
    Events = 26,
    VarDate = 27,
    Modifier = 28,
    Am = 29,
    Pm = 30,
    To = 31,
    LParen = 32,
    RParen = 33,
    UnexpectedChar = 34,
}

/// JavaCC's `tokenImage` table.
pub const TOKEN_IMAGES: [&str; 35] = [
    "<EOF>",
    "<WS>",
    "\",\"",
    "\";\"",
    "\":\"",
    "\"+\"",
    "<HYPHEN>",
    "\"/\"",
    "\".\"",
    "\"h\"",
    "\"[\"",
    "\"]\"",
    "\"\\\"\"",
    "<ENDQUOTE>",
    "<CHAR>",
    "<NUMBER>",
    "<DIGIT>",
    "\"||\"",
    "\"24/7\"",
    "<DAYS>",
    "\"week\"",
    "<WEEKDAY>",
    "<WEEKDAY3>",
    "<WEEKDAYDE>",
    "<MONTH>",
    "<HOLIDAYS>",
    "<EVENTS>",
    "\"easter\"",
    "<MODIFIER>",
    "<AM>",
    "<PM>",
    "<TO>",
    "\"(\"",
    "\")\"",
    "<UNEXPECTED_CHAR>",
];

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Kind,
    pub image: String,
    pub begin_line: i64,
    pub begin_column: i64,
    pub preceded_by_ws: bool,
}

const WS_CHARS: [char; 14] = [
    '\r', '\n', ' ', '\t', '\u{200A}', '\u{2009}', '\u{00A0}', '\u{2008}', '\u{2002}',
    '\u{2007}', '\u{3000}', '\u{2003}', '\u{2006}', '\u{2005}',
];

fn char_eq_ci(a: char, b: char) -> bool {
    a == b || a.to_ascii_lowercase() == b.to_ascii_lowercase()
}

fn starts_with_ci(chars: &[char], pos: usize, text: &str) -> bool {
    let mut index = pos;
    for expected in text.chars() {
        if index >= chars.len() || !char_eq_ci(chars[index], expected) {
            return false;
        }
        index += 1;
    }
    true
}

fn starts_with_exact(chars: &[char], pos: usize, text: &str) -> bool {
    let mut index = pos;
    for expected in text.chars() {
        if index >= chars.len() || chars[index] != expected {
            return false;
        }
        index += 1;
    }
    true
}

fn advance_position(line: &mut i64, column: &mut i64, c: char) {
    if c == '\n' || c == '\r' {
        *line += 1;
        *column = 0;
    }
    *column += 1;
}

/// Splits the input into tokens. `WS` is a special token (skipped, remembered as
/// `preceded_by_ws`); quotes switch to the comment state.
pub fn tokenize(input: &str) -> Vec<Token> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut pos = 0;
    let mut line = 1i64;
    let mut column = 1i64;
    let mut in_comment = false;
    let mut saw_ws = false;
    while pos < chars.len() {
        let begin_line = line;
        let begin_column = column;
        let (kind, length) = match_token(&chars, pos, in_comment);
        for index in pos..pos + length {
            advance_position(&mut line, &mut column, chars[index]);
        }
        pos += length;
        if kind == Kind::Ws {
            saw_ws = true;
            continue;
        }
        if kind == Kind::Quote {
            in_comment = true;
        } else if kind == Kind::EndQuote {
            in_comment = false;
        }
        let raw: String = chars[pos - length..pos].iter().collect();
        let image = token_image(kind, &raw);
        tokens.push(Token {
            kind,
            image,
            begin_line,
            begin_column,
            preceded_by_ws: saw_ws,
        });
        saw_ws = false;
    }
    tokens.push(Token {
        kind: Kind::Eof,
        image: String::new(),
        begin_line: line,
        begin_column: column - 1,
        preceded_by_ws: saw_ws,
    });
    tokens
}

/// The JavaCC token action: normalize the matched text.
fn token_image(kind: Kind, raw: &str) -> String {
    match kind {
        Kind::Weekday => capitalize(raw),
        Kind::Weekday3 => capitalize(raw).chars().take(2).collect(),
        Kind::WeekdayDe => de_weekday_to_en(raw).map(|day| day.name()).unwrap_or_default().to_string(),
        Kind::Month => capitalize(raw),
        Kind::Holidays => raw.to_uppercase(),
        Kind::Events | Kind::VarDate | Kind::Modifier => raw.to_lowercase(),
        _ => raw.to_string(),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.to_lowercase().chars().collect::<Vec<_>>();
    if let Some(first) = chars.first_mut() {
        *first = first.to_uppercase().next().unwrap_or(*first);
    }
    chars.into_iter().collect()
}

fn de_weekday_to_en(text: &str) -> Option<WeekDay> {
    match text.to_lowercase().as_str() {
        "mo" => Some(WeekDay::Mo),
        "di" => Some(WeekDay::Tu),
        "mi" => Some(WeekDay::We),
        "do" => Some(WeekDay::Th),
        "fr" => Some(WeekDay::Fr),
        "sa" => Some(WeekDay::Sa),
        "so" => Some(WeekDay::Su),
        _ => None,
    }
}

const WEEKDAYS: [&str; 7] = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
const WEEKDAYS3: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const WEEKDAYS_DE: [&str; 7] = ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const EVENTS: [&str; 4] = ["sunrise", "sunset", "dawn", "dusk"];
const MODIFIERS: [&str; 4] = ["open", "closed", "off", "unknown"];

/// Longest match wins; on a tie the earliest declaration wins.
fn match_token(chars: &[char], pos: usize, in_comment: bool) -> (Kind, usize) {
    let mut best: Option<(Kind, usize)> = None;
    fn consider(best: &mut Option<(Kind, usize)>, kind: Kind, length: usize) {
        if length > 0 && best.is_none_or(|(_, best_length)| length > best_length) {
            *best = Some((kind, length));
        }
    }
    if in_comment {
        if chars[pos] == '"' {
            consider(&mut best, Kind::EndQuote, 1);
        } else if chars[pos] != '\\' {
            consider(&mut best, Kind::Char, 1);
        }
        // <*> TOKEN: UNEXPECTED_CHAR
        if chars[pos] != ' ' {
            consider(&mut best, Kind::UnexpectedChar, 1);
        }
        return best.unwrap_or((Kind::UnexpectedChar, 1));
    }
    if WS_CHARS.contains(&chars[pos]) {
        consider(&mut best, Kind::Ws, 1);
    }
    let literals: [(Kind, &str); 12] = [
        (Kind::Comma, ","),
        (Kind::Semicolon, ";"),
        (Kind::Colon, ":"),
        (Kind::Plus, "+"),
        (Kind::Slash, "/"),
        (Kind::Stop, "."),
        (Kind::H, "h"),
        (Kind::BracketLeft, "["),
        (Kind::BracketRight, "]"),
        (Kind::Quote, "\""),
        (Kind::LParen, "("),
        (Kind::RParen, ")"),
    ];
    for (kind, text) in literals {
        if starts_with_exact(chars, pos, text) {
            consider(&mut best, kind, text.chars().count());
        }
    }
    if matches!(chars[pos], '-' | '\u{2013}' | '\u{2014}') {
        consider(&mut best, Kind::Hyphen, 1);
    }
    let digits = chars[pos..].iter().take_while(|c| c.is_ascii_digit()).count();
    consider(&mut best, Kind::Number, digits);
    if starts_with_exact(chars, pos, "||") {
        consider(&mut best, Kind::FallbackSeparator, 2);
    }
    if starts_with_ci(chars, pos, "24/7") {
        consider(&mut best, Kind::Always, 4);
    }
    if starts_with_ci(chars, pos, "days") {
        consider(&mut best, Kind::Days, 4);
    } else if starts_with_ci(chars, pos, "day") {
        consider(&mut best, Kind::Days, 3);
    }
    if starts_with_ci(chars, pos, "week") {
        consider(&mut best, Kind::Week, 4);
    }
    for day in WEEKDAYS {
        if starts_with_ci(chars, pos, day) {
            consider(&mut best, Kind::Weekday, 2);
            break;
        }
    }
    for day in WEEKDAYS3 {
        if starts_with_ci(chars, pos, day) {
            consider(&mut best, Kind::Weekday3, 3);
            break;
        }
    }
    for day in WEEKDAYS_DE {
        if starts_with_ci(chars, pos, day) {
            consider(&mut best, Kind::WeekdayDe, 2);
            break;
        }
    }
    for month in MONTHS {
        if starts_with_ci(chars, pos, month) {
            consider(&mut best, Kind::Month, 3);
            break;
        }
    }
    if starts_with_ci(chars, pos, "SH") || starts_with_ci(chars, pos, "PH") {
        consider(&mut best, Kind::Holidays, 2);
    }
    for event in EVENTS {
        if starts_with_ci(chars, pos, event) {
            consider(&mut best, Kind::Events, event.chars().count());
            break;
        }
    }
    if starts_with_ci(chars, pos, "easter") {
        consider(&mut best, Kind::VarDate, 6);
    }
    for modifier in MODIFIERS {
        if starts_with_ci(chars, pos, modifier) {
            consider(&mut best, Kind::Modifier, modifier.chars().count());
            break;
        }
    }
    for (kind, short) in [(Kind::Am, "am"), (Kind::Pm, "pm")] {
        if starts_with_ci(chars, pos, short) {
            consider(&mut best, kind, 2);
        }
        let letter = short.chars().next().unwrap();
        if char_eq_ci(chars[pos], letter) {
            // letter STOP letter ( STOP )?
            let mut index = pos + 1;
            if index < chars.len() && chars[index] == '.' {
                index += 1;
                if index < chars.len() && char_eq_ci(chars[index], short.chars().nth(1).unwrap()) {
                    index += 1;
                    if index < chars.len() && chars[index] == '.' {
                        index += 1;
                    }
                    consider(&mut best, kind, index - pos);
                }
            }
        }
    }
    for text in [" to ", " a ", " à ", " до ", " bis "] {
        if starts_with_ci(chars, pos, text) {
            consider(&mut best, Kind::To, text.chars().count());
        }
    }
    if chars[pos] != ' ' {
        // Declared last, so it only wins when nothing else matches.
        if best.is_none() {
            consider(&mut best, Kind::UnexpectedChar, 1);
        }
    }
    best.unwrap_or((Kind::UnexpectedChar, 1))
}

// ---------------------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------------------

pub const UNDEFINED_TIME: i32 = i32::MIN;
pub const UNDEFINED_MONTH_DAY: i32 = i32::MIN;
pub const UNDEFINED_YEAR: i32 = i32::MIN;
pub const UNDEFINED_WEEK: i32 = i32::MIN;
pub const INVALID_NTH: i32 = i32::MIN;
pub const FIRST_VALID_YEAR: i32 = 1900;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeekDay {
    Mo,
    Tu,
    We,
    Th,
    Fr,
    Sa,
    Su,
}

impl WeekDay {
    pub fn name(self) -> &'static str {
        match self {
            WeekDay::Mo => "Mo",
            WeekDay::Tu => "Tu",
            WeekDay::We => "We",
            WeekDay::Th => "Th",
            WeekDay::Fr => "Fr",
            WeekDay::Sa => "Sa",
            WeekDay::Su => "Su",
        }
    }

    pub fn get_value(text: &str) -> Option<WeekDay> {
        [WeekDay::Mo, WeekDay::Tu, WeekDay::We, WeekDay::Th, WeekDay::Fr, WeekDay::Sa, WeekDay::Su]
            .into_iter()
            .find(|day| day.name() == text)
    }
}

impl fmt::Display for WeekDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Month {
    Jan,
    Feb,
    Mar,
    Apr,
    May,
    Jun,
    Jul,
    Aug,
    Sep,
    Oct,
    Nov,
    Dec,
}

impl Month {
    pub fn name(self) -> &'static str {
        MONTHS[self as usize]
    }

    pub fn get_value(text: &str) -> Option<Month> {
        const ALL: [Month; 12] = [
            Month::Jan,
            Month::Feb,
            Month::Mar,
            Month::Apr,
            Month::May,
            Month::Jun,
            Month::Jul,
            Month::Aug,
            Month::Sep,
            Month::Oct,
            Month::Nov,
            Month::Dec,
        ];
        ALL.into_iter().find(|month| month.name() == text)
    }

    /// `Month.lastDay(year, month)`.
    pub fn last_day(year: i32, month: Month) -> Result<i32, OhError> {
        const LAST_DAY: [i32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        if month != Month::Feb {
            Ok(LAST_DAY[month as usize])
        } else {
            if year == UNDEFINED_YEAR {
                return Err(OhError::Message {
                    key: "missing_day_for_February".to_string(),
                    args: Vec::new(),
                    line: -1,
                    column: -1,
                });
            }
            if (year / 4) * 4 == year && year / 100 * 100 != year {
                Ok(29)
            } else {
                Ok(28)
            }
        }
    }
}

impl fmt::Display for Month {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarDate {
    Easter,
}

impl VarDate {
    pub fn name(self) -> &'static str {
        "easter"
    }

    pub fn get_value(text: &str) -> Option<VarDate> {
        if text == "easter" { Some(VarDate::Easter) } else { None }
    }
}

impl fmt::Display for VarDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Dawn,
    Sunrise,
    Dusk,
    Sunset,
}

impl Event {
    pub fn name(self) -> &'static str {
        match self {
            Event::Dawn => "dawn",
            Event::Sunrise => "sunrise",
            Event::Dusk => "dusk",
            Event::Sunset => "sunset",
        }
    }

    pub fn get_value(text: &str) -> Option<Event> {
        [Event::Dawn, Event::Sunrise, Event::Dusk, Event::Sunset]
            .into_iter()
            .find(|event| event.name() == text)
    }
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HolidayType {
    Ph,
    Sh,
}

impl HolidayType {
    pub fn name(self) -> &'static str {
        match self {
            HolidayType::Ph => "PH",
            HolidayType::Sh => "SH",
        }
    }
}

impl fmt::Display for HolidayType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    Open,
    Closed,
    Off,
    Unknown,
}

impl Modifier {
    pub fn name(self) -> &'static str {
        match self {
            Modifier::Open => "open",
            Modifier::Closed => "closed",
            Modifier::Off => "off",
            Modifier::Unknown => "unknown",
        }
    }

    pub fn get_value(text: &str) -> Option<Modifier> {
        [Modifier::Open, Modifier::Closed, Modifier::Off, Modifier::Unknown]
            .into_iter()
            .find(|modifier| modifier.name() == text)
    }
}

impl fmt::Display for Modifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Nth {
    pub start_nth: i32,
    pub end_nth: i32,
}

impl Nth {
    pub fn new() -> Nth {
        Nth { start_nth: INVALID_NTH, end_nth: INVALID_NTH }
    }
}

impl fmt::Display for Nth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.start_nth != INVALID_NTH {
            write!(f, "{}", self.start_nth)?;
        }
        if self.end_nth != INVALID_NTH {
            write!(f, "-{}", self.end_nth)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WeekDayRange {
    pub start_day: Option<WeekDay>,
    pub end_day: Option<WeekDay>,
    pub nths: Option<Vec<Nth>>,
    pub offset: i32,
}

impl fmt::Display for WeekDayRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(start) = self.start_day {
            write!(f, "{start}")?;
        }
        if let Some(end) = self.end_day {
            write!(f, "-{end}")?;
        } else if let Some(nths) = &self.nths {
            if !nths.is_empty() {
                f.write_str("[")?;
                for (index, nth) in nths.iter().enumerate() {
                    write!(f, "{nth}")?;
                    if index + 1 != nths.len() {
                        f.write_str(",")?;
                    }
                }
                f.write_str("]")?;
                if self.offset != 0 {
                    f.write_str(if self.offset > 0 { " +" } else { " -" })?;
                    write!(f, "{}", self.offset.abs())?;
                    f.write_str(" day")?;
                    if self.offset.abs() > 1 {
                        f.write_str("s")?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holiday {
    pub holiday_type: HolidayType,
    pub offset: i32,
    pub use_as_week_day: bool,
    pub after_week_days: bool,
}

impl fmt::Display for Holiday {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.holiday_type)?;
        if self.offset != 0 {
            f.write_str(if self.offset > 0 { " +" } else { " -" })?;
            write!(f, "{}", self.offset.abs())?;
            f.write_str(" day")?;
            if self.offset.abs() > 1 {
                f.write_str("s")?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WeekRange {
    pub start_week: i32,
    pub end_week: i32,
    pub interval: i32,
}

impl fmt::Display for WeekRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}", self.start_week)?;
        if self.end_week != UNDEFINED_WEEK {
            write!(f, "-{:02}", self.end_week)?;
            if self.interval > 0 {
                write!(f, "/{}", self.interval)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct YearRange {
    pub start_year: i32,
    pub end_year: i32,
    pub interval: i32,
    pub open_ended: bool,
}

impl fmt::Display for YearRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}", self.start_year)?;
        if self.end_year != UNDEFINED_YEAR {
            write!(f, "-{:04}", self.end_year)?;
            if self.interval > 0 {
                write!(f, "/{}", self.interval)?;
            }
        } else if self.open_ended {
            f.write_str("+")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateWithOffset {
    pub open_ended: bool,
    pub year: i32,
    pub month: Option<Month>,
    pub day: i32,
    pub nth_week_day: Option<WeekDay>,
    pub nth: i32,
    pub week_day_offset_positive: bool,
    pub week_day_offset: Option<WeekDay>,
    pub day_offset: i32,
    pub var_date: Option<VarDate>,
}

impl Default for DateWithOffset {
    fn default() -> Self {
        DateWithOffset {
            open_ended: false,
            year: UNDEFINED_YEAR,
            month: None,
            day: UNDEFINED_MONTH_DAY,
            nth_week_day: None,
            nth: 0,
            week_day_offset_positive: true,
            week_day_offset: None,
            day_offset: 0,
            var_date: None,
        }
    }
}

impl DateWithOffset {
    pub fn undefined_day(&self) -> bool {
        self.day == UNDEFINED_MONTH_DAY
            && self.nth_week_day.is_none()
            && self.week_day_offset.is_none()
            && self.var_date.is_none()
    }

    pub fn undefined_year(&self) -> bool {
        self.year == UNDEFINED_YEAR
    }

    pub fn is_undefined(&self) -> bool {
        self.year == UNDEFINED_YEAR
            && self.month.is_none()
            && self.day == UNDEFINED_MONTH_DAY
            && self.var_date.is_none()
    }

    pub fn set_year(&mut self, year: i32) -> Result<(), OhError> {
        if year != UNDEFINED_YEAR && year < FIRST_VALID_YEAR {
            return Err(OhError::Message {
                key: "earlier_than".to_string(),
                args: vec![year.to_string(), FIRST_VALID_YEAR.to_string()],
                line: -1,
                column: -1,
            });
        }
        self.year = year;
        Ok(())
    }

    pub fn set_day(&mut self, day: i32) -> Result<(), OhError> {
        if day != UNDEFINED_MONTH_DAY && !(1..=31).contains(&day) {
            return Err(OhError::Message {
                key: "invalid_month_day".to_string(),
                args: vec![day.to_string()],
                line: -1,
                column: -1,
            });
        }
        self.day = day;
        Ok(())
    }
}

impl fmt::Display for DateWithOffset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.undefined_year() {
            write!(f, "{}", self.year)?;
        }
        if let Some(month) = self.month {
            if !self.undefined_year() {
                f.write_str(" ")?;
            }
            write!(f, "{month}")?;
        }
        if let Some(nth_week_day) = self.nth_week_day {
            if self.month.is_some() {
                f.write_str(" ")?;
            }
            write!(f, "{nth_week_day}[{}]", self.nth)?;
        }
        if self.day != UNDEFINED_MONTH_DAY {
            if !self.undefined_year() || self.month.is_some() {
                f.write_str(" ")?;
            }
            write!(f, "{:02}", self.day)?;
        } else if let Some(var_date) = self.var_date {
            if !self.undefined_year() {
                f.write_str(" ")?;
            }
            write!(f, "{var_date}")?;
        }
        if let Some(week_day_offset) = self.week_day_offset {
            f.write_str(if self.week_day_offset_positive { "+" } else { "-" })?;
            write!(f, "{week_day_offset}")?;
        }
        if self.day_offset != 0 {
            f.write_str(if self.day_offset > 0 { " +" } else { " -" })?;
            write!(f, "{}", self.day_offset.abs())?;
            f.write_str(" day")?;
            if self.day_offset.abs() > 1 {
                f.write_str("s")?;
            }
        }
        if self.open_ended {
            f.write_str("+")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DateRange {
    pub start_date: Option<DateWithOffset>,
    pub end_date: Option<DateWithOffset>,
    pub interval: i32,
}

impl fmt::Display for DateRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(start) = &self.start_date {
            write!(f, "{start}")?;
        }
        if let Some(end) = &self.end_date {
            if !end.is_undefined() {
                write!(f, "-{end}")?;
            }
        }
        if self.interval > 0 {
            write!(f, "/{}", self.interval)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VariableTime {
    pub event: Option<Event>,
    pub offset: i32,
}

impl fmt::Display for VariableTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(event) = self.event {
            if self.offset != 0 {
                write!(f, "({event}")?;
                f.write_str(if self.offset >= 0 { "+" } else { "-" })?;
                let abs = self.offset.abs();
                write!(f, "{:02}:{:02})", abs / 60, abs % 60)?;
            } else {
                write!(f, "{event}")?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeSpan {
    pub start: i32,
    pub start_event: Option<VariableTime>,
    pub end: i32,
    pub end_event: Option<VariableTime>,
    pub open_ended: bool,
    pub interval: i32,
}

impl Default for TimeSpan {
    fn default() -> Self {
        TimeSpan {
            start: UNDEFINED_TIME,
            start_event: None,
            end: UNDEFINED_TIME,
            end_event: None,
            open_ended: false,
            interval: 0,
        }
    }
}

fn append_time(out: &mut String, minutes: i32) {
    out.push_str(&format!("{:02}:{:02}", minutes / 60, minutes % 60));
}

impl fmt::Display for TimeSpan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = String::new();
        if let Some(start_event) = &self.start_event {
            out.push_str(&start_event.to_string());
        } else {
            append_time(&mut out, self.start);
        }
        if let Some(end_event) = &self.end_event {
            out.push('-');
            out.push_str(&end_event.to_string());
        } else if self.end != UNDEFINED_TIME {
            out.push('-');
            let temp_end = if self.start != UNDEFINED_TIME
                && (self.end - self.start) < 1440
                && self.end > 1440
            {
                self.end - 1440
            } else {
                self.end
            };
            append_time(&mut out, temp_end);
        }
        if self.open_ended {
            out.push('+');
        }
        if self.interval != 0 {
            out.push('/');
            append_time(&mut out, self.interval);
        }
        f.write_str(&out)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleModifier {
    pub modifier: Option<Modifier>,
    pub comment: Option<String>,
}

impl fmt::Display for RuleModifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(modifier) = self.modifier {
            write!(f, "{modifier}")?;
        }
        if let Some(comment) = &self.comment {
            if self.modifier.is_some() {
                f.write_str(" ")?;
            }
            write!(f, "\"{comment}\"")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rule {
    pub fall_back: bool,
    pub additive: bool,
    pub twentyfourseven: bool,
    pub colon_for_clarification: bool,
    pub comment: Option<String>,
    pub years: Option<Vec<YearRange>>,
    pub weeks: Option<Vec<WeekRange>>,
    pub dates: Option<Vec<DateRange>>,
    pub holidays: Option<Vec<Holiday>>,
    pub days: Option<Vec<WeekDayRange>>,
    pub times: Option<Vec<TimeSpan>>,
    pub modifier: Option<RuleModifier>,
}

impl Rule {
    pub fn is_empty(&self) -> bool {
        if self.twentyfourseven {
            return false;
        }
        if self.comment.as_deref().is_some_and(|comment| !comment.is_empty()) {
            return false;
        }
        if self.years.as_ref().is_some_and(|list| !list.is_empty()) {
            return false;
        }
        if self.weeks.as_ref().is_some_and(|list| !list.is_empty()) {
            return false;
        }
        if self.dates.as_ref().is_some_and(|list| !list.is_empty()) {
            return false;
        }
        if self.holidays.as_ref().is_some_and(|list| !list.is_empty()) {
            return false;
        }
        if self.days.as_ref().is_some_and(|list| !list.is_empty()) {
            return false;
        }
        if self.times.as_ref().is_some_and(|list| !list.is_empty()) {
            return false;
        }
        self.modifier.is_none()
    }
}

fn print_list<T: fmt::Display>(
    out: &mut String,
    add_space: bool,
    prefix: &str,
    list: Option<&Vec<T>>,
) {
    if let Some(list) = list {
        if add_space && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(prefix);
        for (index, item) in list.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(&item.to_string());
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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
            print_list(&mut out, true, "", self.years.as_ref());
            print_list(&mut out, true, "week ", self.weeks.as_ref());
            print_list(&mut out, true, "", self.dates.as_ref());
            if self.colon_for_clarification {
                out.push(':');
            }
            let mut add_space = true;
            let mut holidays_temp: Vec<Holiday> = Vec::new();
            if let Some(holidays) = &self.holidays {
                for holiday in holidays {
                    if !holiday.use_as_week_day {
                        holidays_temp.push(holiday.clone());
                    }
                }
                if !holidays_temp.is_empty() {
                    let spaced = !out.is_empty();
                    print_list(&mut out, spaced, "", Some(&holidays_temp));
                    holidays_temp.clear();
                }
                for holiday in holidays {
                    if holiday.use_as_week_day && !holiday.after_week_days {
                        holidays_temp.push(holiday.clone());
                    }
                }
                if !holidays_temp.is_empty() {
                    let spaced = !out.is_empty();
                    print_list(&mut out, spaced, "", Some(&holidays_temp));
                    if self.days.as_ref().is_some_and(|days| !days.is_empty()) {
                        out.push(',');
                        add_space = false;
                    }
                    holidays_temp.clear();
                }
            }
            print_list(&mut out, add_space, "", self.days.as_ref());
            if let Some(holidays) = &self.holidays {
                for holiday in holidays {
                    if holiday.after_week_days {
                        holidays_temp.push(holiday.clone());
                    }
                }
                if !holidays_temp.is_empty() {
                    if self.days.as_ref().is_some_and(|days| !days.is_empty()) {
                        out.push(',');
                        add_space = false;
                    }
                    print_list(&mut out, add_space, "", Some(&holidays_temp));
                }
            }
            print_list(&mut out, true, "", self.times.as_ref());
        }
        if let Some(modifier) = &self.modifier {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&modifier.to_string());
        }
        f.write_str(&out)
    }
}

/// `Util.rulesToOpeningHoursString`: the prettified opening_hours value.
pub fn rules_to_opening_hours_string(rules: &[Rule]) -> String {
    let mut result = String::new();
    let mut first = true;
    for rule in rules {
        if rule.is_empty() {
            continue;
        }
        if !first {
            if rule.additive {
                result.push_str(", ");
            } else if rule.fall_back {
                result.push_str(" || ");
            } else {
                result.push_str("; ");
            }
        } else {
            first = false;
        }
        result.push_str(&rule.to_string());
    }
    result
}

// ---------------------------------------------------------------------------------------
// Errors and localization
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    En,
    De,
}

/// `I18n.tr(key, args)` for the messages the parser produces.
pub fn tr(locale: Locale, key: &str, args: &[&str]) -> String {
    let template = match (locale, key) {
        (Locale::De, "exception_encountered") => "Vorgefunden wurde: {0}",
        (Locale::De, "exception_expecting") => "Erwartet wurde: {0}",
        (Locale::De, "exception_line_column") => "{0} in Zeile {1}, Spalte {2}",
        (Locale::De, "invalid_minutes") => "Ung\u{fc}ltiger Minutenwert",
        (Locale::De, "hours_without_minutes") => "Stunden ohne Minuten",
        (Locale::De, "invalid_week_day_three") => "Wochentag mit 3 Buchstaben",
        (Locale::De, "invalid_week_day_german") => "Deutsche Abk\u{fc}rzung f\u{fc}r den Wochentag",
        (Locale::De, "invalid_month_day") => "{0} ist keine g\u{fc}ltige Tagnummer im Monat",
        (Locale::De, "invalid_time") => "{0} ist kein g\u{fc}ltiger Zeitwert",
        (Locale::De, "missing_month") => "Fehlender Monat",
        (Locale::De, "missing_month_start") => "Fehlender Startmonat",
        (Locale::De, "missing_day_in_range") => "Fehlender Tag im Monat im Datumsbereich {0} {1}",
        (Locale::De, "missing_day_for_February") => "Fehlender Tag im Monat im Datumsbereich f\u{fc}r Februar",
        (Locale::De, "interval_not_allowed_here") => "Intervalle sind hier nicht erlaubt",
        (Locale::De, "to_instead_of_dash") => "`to` anstatt `-`",
        (Locale::De, "earlier_than_time") => "Endzeit fr\u{fc}her als Startzeit",
        (Locale::De, "found") => "{0} gefunden",
        (Locale::De, "24_7_with_other_selectors") => "24/7 mit anderen Regeln verwendet",
        (Locale::De, "holiday_in_weekday_range") => "Feiertag in Wochentagbereich",
        (Locale::De, "earlier_than") => "{0} ist fr\u{fc}her als {1}",
        (_, "exception_encountered") => "Encountered: {0}",
        (_, "exception_expecting") => "Was expecting: {0}",
        (_, "exception_line_column") => "{0} at line {1}, column {2}",
        (_, "invalid_minutes") => "Invalid minutes",
        (_, "hours_without_minutes") => "Hours without minutes",
        (_, "invalid_week_day_three") => "Three character weekday",
        (_, "invalid_week_day_german") => "German weekday abbreviation",
        (_, "invalid_month_day") => "{0} is not a valid month day number",
        (_, "invalid_time") => "{0} is not a valid time",
        (_, "missing_month") => "Missing month",
        (_, "missing_month_start") => "Missing start month",
        (_, "missing_day_in_range") => "Missing month day in date range {0} {1}",
        (_, "missing_day_for_February") => "Missing month day in date range for February",
        (_, "interval_not_allowed_here") => "Interval not allowed here",
        (_, "to_instead_of_dash") => "`to` instead of `-`",
        (_, "earlier_than_time") => "End time earlier than start time",
        (_, "found") => "{0} found",
        (_, "24_7_with_other_selectors") => "24/7 with other selectors",
        (_, "holiday_in_weekday_range") => "Holiday in weekday range",
        (_, "earlier_than") => "{0} is earlier than {1}",
        _ => key,
    };
    let mut out = template.to_string();
    for (index, arg) in args.iter().enumerate() {
        out = out.replace(&format!("{{{index}}}"), arg);
    }
    out
}

/// One parser exception, like `ch.poole.openinghoursparser.OpeningHoursParseException`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OhError {
    /// An exception with a localized message key and optional token position.
    Message {
        key: String,
        args: Vec<String>,
        line: i64,
        column: i64,
    },
    /// A wrapped JavaCC `ParseException`: the rendered encountered tokens, the expected
    /// token sequences (as `tokenImage` indices) and the position of the token before the
    /// error.
    Parse {
        encountered: String,
        expected: Vec<Vec<usize>>,
        line: i64,
        column: i64,
    },
}

impl OhError {
    pub fn message(&self, locale: Locale) -> String {
        match self {
            OhError::Message { key, args, line, column } => {
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let message = tr(locale, key, &arg_refs);
                if *line >= 0 && *column >= 0 {
                    tr(
                        locale,
                        "exception_line_column",
                        &[&message, &line.to_string(), &column.to_string()],
                    )
                } else {
                    message
                }
            }
            OhError::Parse { encountered, expected, line, column } => {
                let mut expected_text = String::new();
                for sequence in expected {
                    for kind in sequence {
                        expected_text.push_str(TOKEN_IMAGES[*kind]);
                        expected_text.push(' ');
                    }
                    if sequence.last().copied().unwrap_or(0) != 0 {
                        expected_text.push_str("...");
                    }
                    expected_text.push('\n');
                }
                let expected_text = expected_text.trim().to_string();
                let mut message = tr(locale, "exception_encountered", &[encountered]);
                if *line >= 0 && *column >= 0 {
                    message = tr(
                        locale,
                        "exception_line_column",
                        &[&message, &line.to_string(), &column.to_string()],
                    );
                }
                if !expected_text.is_empty() {
                    message.push('\n');
                    message.push_str(&tr(locale, "exception_expecting", &[&expected_text]));
                }
                message
            }
        }
    }
}

fn add_escapes(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '"' => out.push_str("\\\""),
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            c if !(' '..='~').contains(&c) => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------------------

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// Index of the last consumed token; `None` before the first one (JavaCC's dummy
    /// `currentToken`).
    last: Option<usize>,
    strict: bool,
    strict_time: bool,
    month_only: bool,
    errors: Vec<OhError>,
}

/// Parses an opening_hours value. On failure every accumulated exception is returned,
/// like `OpeningHoursParser.rules()` throwing an `OpeningHoursParseException`.
pub fn parse(value: &str, strict: bool, strict_time: bool) -> Result<Vec<Rule>, Vec<OhError>> {
    let tokens = tokenize(value);
    let mut parser = Parser {
        tokens,
        pos: 0,
        last: None,
        strict,
        strict_time,
        month_only: false,
        errors: Vec::new(),
    };
    let mut rules = Vec::new();
    parser.rules0(&mut rules);
    if parser.errors.is_empty() {
        Ok(rules)
    } else {
        Err(parser.errors)
    }
}

impl Parser {
    fn peek(&self, offset: usize) -> Kind {
        self.tokens
            .get(self.pos + offset)
            .map(|token| token.kind)
            .unwrap_or(Kind::Eof)
    }

    fn image(&self, offset: usize) -> &str {
        self.tokens
            .get(self.pos + offset)
            .map(|token| token.image.as_str())
            .unwrap_or("")
    }

    fn numeric_image(&self, offset: usize) -> Option<i32> {
        self.image(offset).parse::<i32>().ok()
    }

    fn between(&self, offset: usize, lower: i32, upper: i32) -> bool {
        self.numeric_image(offset)
            .is_some_and(|value| value >= lower && value <= upper)
    }

    fn equals_or_more(&self, offset: usize, lower: i32) -> bool {
        self.numeric_image(offset).is_some_and(|value| value >= lower)
    }

    fn preceded_by_ws(&self, offset: usize) -> bool {
        self.tokens
            .get(self.pos + offset)
            .is_some_and(|token| token.preceded_by_ws)
    }

    fn consume(&mut self) -> Token {
        let token = self.tokens[self.pos].clone();
        self.last = Some(self.pos);
        self.pos += 1;
        token
    }

    /// Runs `f` as JavaCC lookahead and restores the parser position. Like JavaCC it does
    /// not run actions: a structurally valid prefix that only fails on a semantic
    /// production (a `Message` error) counts as matched, because the real parse will run
    /// and raise it. A structural (`Parse`) error means the lookahead fails.
    fn lookahead_ok(&mut self, f: impl FnOnce(&mut Self) -> Result<(), OhError>) -> bool {
        let saved_pos = self.pos;
        let saved_last = self.last;
        let saved_month_only = self.month_only;
        let result = f(self);
        self.pos = saved_pos;
        self.last = saved_last;
        self.month_only = saved_month_only;
        match result {
            Ok(()) | Err(OhError::Message { .. }) => true,
            Err(OhError::Parse { .. }) => false,
        }
    }

    /// Runs `f` speculatively and keeps its value only on success (used for decisions whose
    /// failure is not an error).
    fn attempt<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, OhError>) -> Option<T> {
        let saved_pos = self.pos;
        let saved_last = self.last;
        let saved_month_only = self.month_only;
        match f(self) {
            Ok(value) => Some(value),
            Err(_) => {
                self.pos = saved_pos;
                self.last = saved_last;
                self.month_only = saved_month_only;
                None
            }
        }
    }

    fn expected_error(&self, expected: Vec<Vec<Kind>>) -> OhError {
        let (line, column) = match self.last {
            Some(index) => (
                self.tokens[index].begin_line,
                self.tokens[index].begin_column,
            ),
            None => (0, 0),
        };
        let expected: Vec<Vec<usize>> = expected
            .into_iter()
            .map(|sequence| sequence.into_iter().map(|kind| kind as usize).collect())
            .collect();
        let max_size = expected.iter().map(Vec::len).max().unwrap_or(0);
        let first = self.last.map(|index| index + 1).unwrap_or(0);
        let mut encountered = String::new();
        for step in 0..max_size {
            if step != 0 {
                encountered.push(' ');
            }
            let Some(token) = self.tokens.get(first + step) else {
                break;
            };
            if token.kind == Kind::Eof {
                encountered.push_str(TOKEN_IMAGES[0]);
                break;
            }
            encountered.push(' ');
            encountered.push_str(TOKEN_IMAGES[token.kind as usize]);
            encountered.push_str(" \"");
            encountered.push_str(&add_escapes(&token.image));
            encountered.push_str(" \"");
        }
        OhError::Parse {
            encountered,
            expected,
            line,
            column,
        }
    }

    fn expect(&mut self, kind: Kind, expected: &[&[Kind]]) -> Result<Token, OhError> {
        if self.peek(0) == kind {
            Ok(self.consume())
        } else {
            Err(self.expected_error(expected.iter().map(|s| s.to_vec()).collect()))
        }
    }

    fn message_error(&self, key: &str, args: &[&str], position: Option<usize>) -> OhError {
        let (line, column) = match position {
            Some(index) => (
                self.tokens[index].begin_line,
                self.tokens[index].begin_column,
            ),
            None => (-1, -1),
        };
        OhError::Message {
            key: key.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            line,
            column,
        }
    }

    /// `new OpeningHoursParseException(message, token.next)`.
    fn message_error_next(&self, key: &str, args: &[&str]) -> OhError {
        self.message_error(key, args, Some(self.pos))
    }

    /// `error_skip`: drop tokens up to and including the next separator.
    fn error_skip(&mut self) {
        loop {
            let kind = self.peek(0);
            if kind != Kind::Eof {
                self.consume();
            }
            if matches!(
                kind,
                Kind::Semicolon | Kind::Comma | Kind::FallbackSeparator | Kind::Hyphen | Kind::Eof
            ) {
                break;
            }
        }
    }

    fn rules0(&mut self, result: &mut Vec<Rule>) {
        'outer: loop {
            match self.rule() {
                Ok(rule) => result.push(rule),
                Err(error) => {
                    self.errors_push(error);
                    self.error_skip();
                    result.clear();
                    continue;
                }
            }
            loop {
                let kind = self.peek(0);
                let additive = match kind {
                    Kind::Comma => true,
                    Kind::Semicolon | Kind::FallbackSeparator => false,
                    _ => break,
                };
                self.consume();
                match self.rule() {
                    Ok(mut rule) => {
                        rule.additive = additive;
                        rule.fall_back = kind == Kind::FallbackSeparator;
                        result.push(rule);
                    }
                    Err(error) => {
                        self.errors_push(error);
                        self.error_skip();
                        result.clear();
                        continue 'outer;
                    }
                }
            }
            if self.peek(0) == Kind::Eof {
                self.consume();
                return;
            }
            let error = self.expected_error(vec![vec![Kind::Eof]]);
            self.errors_push(error);
            self.error_skip();
            result.clear();
        }
    }

    fn errors_push(&mut self, error: OhError) {
        self.errors.push(error);
    }

    // ----- rule -------------------------------------------------------------------------

    fn rule(&mut self) -> Result<Rule, OhError> {
        let mut comment = None;
        let mut years = None;
        let mut weeks = None;
        let mut dates = None;
        let mut colon_for_clarification = false;

        if self.peek(0) == Kind::Quote && self.comment_then_colon() {
            comment = Some(self.comment()?);
            self.expect(Kind::Colon, &[&[Kind::Colon]])?;
        } else {
            if self.starts_year_selector() {
                years = Some(self.year_selector()?);
            }
            if self.peek(0) == Kind::Week {
                weeks = Some(self.week_selector()?);
            }
            if self.starts_date_selector() {
                dates = Some(self.date_selector()?);
            }
            if self.peek(0) == Kind::Colon {
                self.consume();
                colon_for_clarification = true;
            }
        }

        let mut twentyfourseven = false;
        let mut holidays: Option<Vec<Holiday>> = None;
        let mut days: Option<Vec<WeekDayRange>> = None;
        let mut times: Option<Vec<TimeSpan>> = None;

        if self.peek(0) == Kind::Always {
            self.consume();
            if self.strict && (years.is_some() || weeks.is_some() || dates.is_some()) {
                return Err(self.message_error_next("24_7_with_other_selectors", &[]));
            } else if years.is_some() || weeks.is_some() || dates.is_some() {
                times = Some(vec![TimeSpan {
                    start: 0,
                    end: 1440,
                    ..TimeSpan::default()
                }]);
            } else {
                twentyfourseven = true;
            }
        } else {
            if self.peek(0) == Kind::Holidays {
                holidays = Some(self.holiday_sequence()?);
            }
            // ( ( COMMA weekday_selector | weekday_selector ) holiday/weekday list )?
            let holidays_before = holidays.clone();
            let matches = self.lookahead_ok(|parser| {
                parser.weekday_group(holidays_before.clone()).map(|_| ())
            });
            if matches {
                let (parsed_holidays, parsed_days) =
                    self.weekday_group(holidays_before)?;
                holidays = parsed_holidays;
                days = parsed_days;
            }
            if self.peek(0) == Kind::Colon {
                self.consume();
            }
            if self.starts_time_selector() {
                times = Some(self.time_selector()?);
            }
        }

        let modifier = self.rule_modifier()?;
        Ok(Rule {
            fall_back: false,
            additive: false,
            twentyfourseven,
            colon_for_clarification,
            comment,
            years,
            weeks,
            dates,
            holidays,
            days,
            times,
            modifier,
        })
    }

    /// The `( ( COMMA weekday_selector | weekday_selector ) ... )?` group of `rule()`.
    fn weekday_group(
        &mut self,
        mut holidays: Option<Vec<Holiday>>,
    ) -> Result<(Option<Vec<Holiday>>, Option<Vec<WeekDayRange>>), OhError> {
        let with_comma = self.peek(0) == Kind::Comma;
        if with_comma {
            self.consume();
        }
        let mut days = Some(self.weekday_selector()?);
        if let Some(holidays) = &mut holidays {
            for holiday in holidays.iter_mut() {
                holiday.use_as_week_day = with_comma;
            }
        }
        loop {
            if self.peek(0) != Kind::Comma || !starts_holiday_at(self, 1) {
                break;
            }
            self.consume();
            let mut hs2 = self.holiday_sequence()?;
            for holiday in &mut hs2 {
                holiday.use_as_week_day = true;
                holiday.after_week_days = true;
            }
            match &mut holidays {
                Some(holidays) => holidays.extend(hs2),
                None => holidays = Some(hs2),
            }
            loop {
                if self.peek(0) != Kind::Comma || !starts_weekday_at(self, 1) {
                    break;
                }
                self.consume();
                let ds2 = self.weekday_selector()?;
                if self.strict {
                    return Err(self.message_error_next("holiday_in_weekday_range", &[]));
                }
                match &mut days {
                    Some(days) => days.extend(ds2),
                    None => days = Some(ds2),
                }
            }
        }
        Ok((holidays, days))
    }

    /// `LOOKAHEAD(comment() < COLON >)`.
    fn comment_then_colon(&self) -> bool {
        let mut index = self.pos + 1;
        while index < self.tokens.len() && self.tokens[index].kind != Kind::EndQuote {
            index += 1;
        }
        self.tokens
            .get(index + 1)
            .is_some_and(|token| token.kind == Kind::Colon)
    }

    fn comment(&mut self) -> Result<String, OhError> {
        self.expect(Kind::Quote, &[&[Kind::Quote]])?;
        let mut builder = String::new();
        while self.peek(0) == Kind::Char {
            let token = self.consume();
            if token.image.chars().count() < 2 {
                if let Some(c) = token.image.chars().next() {
                    builder.push(c);
                }
            }
        }
        self.expect(Kind::EndQuote, &[&[Kind::EndQuote]])?;
        Ok(builder)
    }

    fn rule_modifier(&mut self) -> Result<Option<RuleModifier>, OhError> {
        let mut modifier = RuleModifier::default();
        if self.peek(0) == Kind::Modifier {
            let token = self.consume();
            modifier.modifier = Modifier::get_value(&token.image);
        }
        if self.peek(0) == Kind::Quote {
            modifier.comment = Some(self.comment()?);
        }
        if modifier.modifier.is_none() && modifier.comment.is_none() {
            return Ok(None);
        }
        Ok(Some(modifier))
    }

    // ----- selectors --------------------------------------------------------------------

    fn starts_year_selector(&self) -> bool {
        self.peek(0) == Kind::Number
            && self.peek(1) != Kind::Month
            && self.peek(1) != Kind::VarDate
            && self.equals_or_more(0, FIRST_VALID_YEAR)
    }

    fn year(&mut self) -> Result<i32, OhError> {
        if self.peek(0) == Kind::Number && self.equals_or_more(0, FIRST_VALID_YEAR) {
            Ok(self.consume().image.parse().unwrap())
        } else {
            Err(self.expected_error(vec![vec![Kind::Number]]))
        }
    }

    fn year_range(&mut self) -> Result<YearRange, OhError> {
        let mut range = YearRange::new();
        range.start_year = self.year()?;
        if matches!(self.peek(0), Kind::Hyphen | Kind::To) {
            let to = self.peek(0) == Kind::To;
            self.consume();
            range.end_year = self.year()?;
            if self.strict && to {
                return Err(self.message_error_next("to_instead_of_dash", &[]));
            }
            if self.peek(0) == Kind::Slash {
                range.interval = self.interval()?;
            }
        } else if self.peek(0) == Kind::Plus {
            self.consume();
            range.open_ended = true;
        }
        Ok(range)
    }

    fn year_selector(&mut self) -> Result<Vec<YearRange>, OhError> {
        if self.peek(1) == Kind::Month || self.peek(1) == Kind::VarDate {
            return Err(self.expected_error(vec![vec![Kind::Number]]));
        }
        let mut result = vec![self.year_range()?];
        while self.peek(0) == Kind::Comma
            && self.lookahead_ok(|parser| {
                parser.consume();
                parser.year_range().map(|_| ())
            })
        {
            self.consume();
            result.push(self.year_range()?);
        }
        Ok(result)
    }

    fn weeknum(&mut self) -> Result<i32, OhError> {
        if self.peek(0) == Kind::Number && self.between(0, 1, 54) {
            Ok(self.consume().image.parse().unwrap())
        } else {
            Err(self.expected_error(vec![vec![Kind::Number]]))
        }
    }

    fn week_range(&mut self) -> Result<WeekRange, OhError> {
        let mut range = WeekRange::new();
        range.start_week = self.weeknum()?;
        if matches!(self.peek(0), Kind::Hyphen | Kind::To) {
            let to = self.peek(0) == Kind::To;
            self.consume();
            range.end_week = self.weeknum()?;
            if self.strict && to {
                return Err(self.message_error_next("to_instead_of_dash", &[]));
            }
            if self.peek(0) == Kind::Slash {
                range.interval = self.interval()?;
            }
        }
        Ok(range)
    }

    fn week_selector(&mut self) -> Result<Vec<WeekRange>, OhError> {
        self.expect(Kind::Week, &[&[Kind::Week]])?;
        let mut result = vec![self.week_range()?];
        while self.peek(0) == Kind::Comma
            && self.lookahead_ok(|parser| {
                parser.consume();
                parser.week_range().map(|_| ())
            })
        {
            self.consume();
            result.push(self.week_range()?);
        }
        Ok(result)
    }

    fn starts_date_selector(&self) -> bool {
        (self.peek(0) == Kind::Number
            && matches!(self.peek(1), Kind::Month | Kind::VarDate))
            || self.peek(0) == Kind::Month
            || self.peek(0) == Kind::VarDate
    }

    fn date_selector(&mut self) -> Result<Vec<DateRange>, OhError> {
        let mut result = Vec::new();
        let mut last_month: Option<Month> = None;
        let mut last_year = UNDEFINED_YEAR;
        let first = self.date_range()?;
        result.push(first.clone());
        while self.peek(0) == Kind::Comma
            && self.lookahead_ok(|parser| {
                parser.consume();
                parser.date_range().map(|_| ())
            })
        {
            self.consume();
            let mut next = self.date_range()?;
            if let Some(start) = &mut next.start_date {
                if start.var_date.is_none() {
                    if start.month.is_none() {
                        if self.strict {
                            return Err(self.message_error_next("missing_month_start", &[]));
                        }
                        if last_month.is_none() {
                            let first_start = first.start_date.clone().unwrap();
                            last_month = first_start.month;
                            last_year = first_start.year;
                            if last_month.is_none() {
                                return Err(self.message_error_next("missing_month_start", &[]));
                            }
                        }
                        start.month = last_month;
                        start.year = last_year;
                    } else {
                        last_month = start.month;
                        last_year = start.year;
                    }
                }
            }
            result.push(next);
        }
        Ok(result)
    }

    fn date_range(&mut self) -> Result<DateRange, OhError> {
        let mut range = DateRange::default();
        let mut start = self.datewithoffset(false)?;
        if self.strict && start.var_date.is_none() && start.month.is_none() {
            return Err(self.message_error_next("missing_month", &[]));
        }
        range.start_date = Some(start.clone());
        if matches!(self.peek(0), Kind::Hyphen | Kind::To) {
            let to = self.peek(0) == Kind::To;
            self.consume();
            let mut end = self.datewithoffset(start.undefined_day())?;
            if self.peek(0) == Kind::Slash {
                range.interval = self.interval()?;
                if start.day != UNDEFINED_MONTH_DAY
                    || end.day != UNDEFINED_MONTH_DAY
                    || start.var_date.is_some()
                    || end.var_date.is_some()
                {
                    return Err(self.message_error_next("interval_not_allowed_here", &[]));
                }
            }
            if self.strict && to {
                return Err(self.message_error_next("to_instead_of_dash", &[]));
            }
            if (start.undefined_day() || end.undefined_day())
                && range.interval == 0
                && (!start.undefined_year() || !end.undefined_year())
            {
                if self.strict {
                    return Err(self.message_error(
                        "missing_day_in_range",
                        &[&start.to_string(), &end.to_string()],
                        Some(self.pos),
                    ));
                }
                if start.undefined_day() {
                    start.set_day(1)?;
                }
                if end.undefined_day() {
                    let Some(month) = end.month else {
                        return Err(self.message_error("missing_month", &[], Some(self.pos)));
                    };
                    end.set_day(Month::last_day(end.year, month)?)?;
                }
            }
            range.end_date = Some(end);
        } else if self.peek(0) == Kind::Plus {
            self.consume();
            start.open_ended = true;
        }
        range.start_date = Some(start);
        Ok(range)
    }

    fn daynum(&mut self) -> Result<i32, OhError> {
        let lookahead = self.peek(0) == Kind::Number
            && self.between(0, 1, 31)
            && !(self.peek(1) == Kind::Colon
                && self.peek(2) == Kind::Number
                && self.peek(3) != Kind::Colon);
        if lookahead {
            let token = self.consume();
            if self.strict && token.image.len() != 2 {
                return Err(self.message_error_next("invalid_month_day", &[&token.image]));
            }
            Ok(token.image.parse().unwrap())
        } else {
            Err(self.expected_error(vec![vec![Kind::Number]]))
        }
    }

    fn datewithoffset(&mut self, month_only: bool) -> Result<DateWithOffset, OhError> {
        let saved = self.month_only;
        self.month_only = month_only;
        let result = self.datewithoffset_inner(month_only);
        self.month_only = saved;
        result
    }

    fn datewithoffset_inner(&mut self, month_only: bool) -> Result<DateWithOffset, OhError> {
        let mut dwo = DateWithOffset::default();
        if self.peek(0) == Kind::Number && self.equals_or_more(0, FIRST_VALID_YEAR) {
            let year = self.year()?;
            dwo.set_year(year)?;
        }
        let mut parsed = false;
        if self.lookahead_month_daynum(month_only) {
            if self.peek(0) == Kind::Month {
                let token = self.consume();
                dwo.month = Month::get_value(&token.image);
            }
            let day = self.daynum()?;
            dwo.set_day(day)?;
            parsed = true;
        } else if self.lookahead_month_weekday_nth(month_only) {
            let month = self.expect(Kind::Month, &[&[Kind::Month]])?;
            dwo.month = Month::get_value(&month.image);
            let weekday = self.weekday()?;
            self.expect(Kind::BracketLeft, &[&[Kind::BracketLeft]])?;
            let negative = self.peek(0) == Kind::Hyphen;
            if negative {
                self.consume();
            }
            let nth = self.one2five()?;
            self.expect(Kind::BracketRight, &[&[Kind::BracketRight]])?;
            dwo.nth_week_day = WeekDay::get_value(&weekday);
            dwo.nth = nth.image.parse::<i32>().unwrap();
            if negative {
                dwo.nth = -dwo.nth;
            }
            parsed = true;
        } else if self.peek(0) == Kind::VarDate {
            let token = self.consume();
            dwo.var_date = VarDate::get_value(&token.image);
            parsed = true;
        }
        if parsed {
            if matches!(self.peek(0), Kind::Hyphen | Kind::Plus)
                && matches!(
                    self.peek(1),
                    Kind::Weekday | Kind::Weekday3 | Kind::WeekdayDe
                )
                && self.lookahead_weekday_offset()
            {
                let negative = self.peek(0) == Kind::Hyphen;
                self.consume();
                let weekday = self.consume();
                dwo.week_day_offset_positive = !negative;
                dwo.week_day_offset = WeekDay::get_value(&weekday.image);
            }
            if matches!(self.peek(0), Kind::Hyphen | Kind::Plus)
                && self.peek(1) == Kind::Number
                && self.lookahead_ok(|parser| {
                    parser.consume();
                    parser.number()?;
                    parser.expect(Kind::Days, &[&[Kind::Days]]).map(|_| ())
                })
            {
                let negative = self.peek(0) == Kind::Hyphen;
                self.consume();
                let number = self.number()?;
                self.expect(Kind::Days, &[&[Kind::Days]])?;
                dwo.day_offset =
                    number.image.parse::<i32>().unwrap() * if negative { -1 } else { 1 };
            }
        } else if self.peek(0) == Kind::Month {
            let token = self.consume();
            dwo.month = Month::get_value(&token.image);
        }
        Ok(dwo)
    }

    fn lookahead_month_daynum(&self, month_only: bool) -> bool {
        // LOOKAHEAD(((MONTH)? daynum()), {semantic})
        let offset = if self.peek(0) == Kind::Month { 1 } else { 0 };
        let daynum_matches = self.peek(offset) == Kind::Number
            && self.between(offset, 1, 31)
            && !(self.peek(offset + 1) == Kind::Colon
                && self.peek(offset + 2) == Kind::Number
                && self.peek(offset + 3) != Kind::Colon);
        if !daynum_matches {
            return false;
        }
        (!month_only && self.peek(0) == Kind::Number)
            || (self.peek(0) == Kind::Month && self.peek(1) == Kind::Number)
    }

    fn lookahead_month_weekday_nth(&self, month_only: bool) -> bool {
        // LOOKAHEAD(11, MONTH weekday [BRACKET_LEFT] (HYPHEN)? one2five BRACKET_RIGHT
        //            ((HYPHEN|PLUS) number DAYS)?, {semantic})
        if self.peek(0) != Kind::Month {
            return false;
        }
        let mut offset = 1;
        if !matches!(
            self.peek(offset),
            Kind::Weekday | Kind::Weekday3 | Kind::WeekdayDe
        ) {
            return false;
        }
        offset += 1;
        if self.peek(offset) != Kind::BracketLeft {
            return false;
        }
        offset += 1;
        if self.peek(offset) == Kind::Hyphen {
            offset += 1;
        }
        if !self.between(offset, 1, 5) {
            return false;
        }
        offset += 1;
        if self.peek(offset) != Kind::BracketRight {
            return false;
        }
        offset += 1;
        if matches!(self.peek(offset), Kind::Hyphen | Kind::Plus) {
            offset += 1;
            if !self.equals_or_more(offset, 1) {
                return false;
            }
            offset += 1;
            if self.peek(offset) != Kind::Days {
                return false;
            }
        }
        if month_only {
            return false;
        }
        // The semantic expression, evaluated on the token kinds.
        let base = |k: usize| self.peek(k - 1);
        let hyphen = base(4) == Kind::Hyphen;
        let a = if hyphen { 9 } else { 8 };
        let b = if hyphen { 10 } else { 9 };
        let c = if hyphen { 7 } else { 6 };
        let d = if hyphen { 11 } else { 10 };
        let e = if hyphen { 8 } else { 7 };
        (base(a) == Kind::Days && base(b) != Kind::Comma)
            || (base(a) != Kind::Days && base(c) != Kind::Comma)
            || (base(a) == Kind::Days && base(b) == Kind::Comma && base(d) != Kind::Weekday)
            || (base(a) != Kind::Days && base(c) == Kind::Comma && base(e) != Kind::Weekday)
    }

    fn lookahead_weekday_offset(&self) -> bool {
        // LOOKAHEAD(5, (HYPHEN|PLUS) WEEKDAY, {getToken(1).kind == HYPHEN ||
        //           !precedingWs(getToken(2)) || getToken(5).kind == DAYS})
        self.peek(0) == Kind::Hyphen || !self.preceded_by_ws(1) || self.peek(4) == Kind::Days
    }

    // ----- holidays and weekdays --------------------------------------------------------

    fn holiday(&mut self) -> Result<Holiday, OhError> {
        let token = self.expect(Kind::Holidays, &[&[Kind::Holidays]])?;
        let mut holiday = Holiday {
            holiday_type: if token.image == "PH" {
                HolidayType::Ph
            } else {
                HolidayType::Sh
            },
            offset: 0,
            use_as_week_day: true,
            after_week_days: false,
        };
        if matches!(self.peek(0), Kind::Hyphen | Kind::Plus) {
            let negative = self.peek(0) == Kind::Hyphen;
            self.consume();
            let number = self.number()?;
            self.expect(Kind::Days, &[&[Kind::Days]])?;
            holiday.offset =
                number.image.parse::<i32>().unwrap() * if negative { -1 } else { 1 };
        }
        Ok(holiday)
    }

    fn holiday_sequence(&mut self) -> Result<Vec<Holiday>, OhError> {
        let mut result = vec![self.holiday()?];
        while self.peek(0) == Kind::Comma
            && self.lookahead_ok(|parser| {
                parser.consume();
                parser.holiday().map(|_| ())
            })
        {
            self.consume();
            result.push(self.holiday()?);
        }
        Ok(result)
    }

    fn weekday(&mut self) -> Result<String, OhError> {
        match self.peek(0) {
            Kind::Weekday => Ok(self.consume().image),
            Kind::Weekday3 | Kind::WeekdayDe => {
                let token = self.consume();
                if self.strict {
                    let key = if token.kind == Kind::Weekday3 {
                        "invalid_week_day_three"
                    } else {
                        "invalid_week_day_german"
                    };
                    return Err(self.message_error_next(key, &[]));
                }
                Ok(token.image)
            }
            _ => Err(self.expected_error(vec![
                vec![Kind::Weekday],
                vec![Kind::Weekday3],
                vec![Kind::WeekdayDe],
            ])),
        }
    }

    fn nth(&mut self) -> Result<Nth, OhError> {
        let mut nth = Nth::new();
        if self.lookahead_ok(|parser| {
            if parser.peek(0) == Kind::Hyphen {
                parser.consume();
            }
            parser.one2five().map(|_| ())
        }) {
            let negative = self.peek(0) == Kind::Hyphen;
            if negative {
                self.consume();
            }
            let token = self.one2five()?;
            nth.start_nth = token.image.parse::<i32>().unwrap();
            if negative {
                nth.start_nth = -nth.start_nth;
            }
        }
        if self.peek(0) == Kind::Hyphen {
            self.consume();
            let negative = self.peek(0) == Kind::Hyphen;
            if negative {
                self.consume();
            }
            let token = self.one2five()?;
            nth.end_nth = token.image.parse::<i32>().unwrap();
            if negative {
                nth.end_nth = -nth.end_nth;
            }
        }
        Ok(nth)
    }

    fn weekday_range(&mut self) -> Result<WeekDayRange, OhError> {
        let mut range = WeekDayRange::default();
        let start = self.weekday()?;
        if matches!(self.peek(0), Kind::Hyphen | Kind::To) {
            let to = self.peek(0) == Kind::To;
            self.consume();
            let end = self.weekday()?;
            if self.strict && to {
                return Err(self.message_error_next("to_instead_of_dash", &[]));
            }
            range.end_day = WeekDay::get_value(&end);
        } else if self.peek(0) == Kind::BracketLeft {
            self.consume();
            let first = self.nth()?;
            range.nths.get_or_insert_with(Vec::new).push(first);
            while self.peek(0) == Kind::Comma {
                self.consume();
                let next = self.nth()?;
                range.nths.as_mut().unwrap().push(next);
            }
            self.expect(Kind::BracketRight, &[&[Kind::BracketRight]])?;
            if matches!(self.peek(0), Kind::Hyphen | Kind::Plus) {
                let negative = self.peek(0) == Kind::Hyphen;
                self.consume();
                let number = self.number()?;
                self.expect(Kind::Days, &[&[Kind::Days]])?;
                range.offset =
                    number.image.parse::<i32>().unwrap() * if negative { -1 } else { 1 };
            }
        }
        range.start_day = WeekDay::get_value(&start);
        Ok(range)
    }

    fn weekday_selector(&mut self) -> Result<Vec<WeekDayRange>, OhError> {
        let mut result = vec![self.weekday_range()?];
        while self.peek(0) == Kind::Comma
            && self.lookahead_ok(|parser| {
                parser.consume();
                parser.weekday_range().map(|_| ())
            })
        {
            self.consume();
            result.push(self.weekday_range()?);
        }
        Ok(result)
    }

    // ----- times ------------------------------------------------------------------------

    fn starts_time_selector(&self) -> bool {
        matches!(
            self.peek(0),
            Kind::Number | Kind::Events | Kind::LParen
        )
    }

    fn time_selector(&mut self) -> Result<Vec<TimeSpan>, OhError> {
        let mut result = vec![self.timespan()?];
        while self.peek(0) == Kind::Comma
            && self.lookahead_ok(|parser| {
                parser.consume();
                parser.timespan().map(|_| ())
            })
        {
            self.consume();
            result.push(self.timespan()?);
        }
        Ok(result)
    }

    fn timespan(&mut self) -> Result<TimeSpan, OhError> {
        let mut span = TimeSpan::default();
        match self.peek(0) {
            Kind::Events | Kind::LParen => span.start_event = Some(self.variabletime()?),
            _ => span.start = self.time()?,
        }
        let mut start_plus = false;
        let mut end_plus = false;
        if self.peek(0) == Kind::Plus {
            self.consume();
            start_plus = true;
        } else if matches!(self.peek(0), Kind::Hyphen | Kind::To) {
            // JavaCC lookahead commits only when the whole range can be parsed.
            let matches = self.lookahead_ok(|parser| {
                parser.consume();
                match parser.peek(0) {
                    Kind::Events | Kind::LParen => parser.variabletime().map(|_| ()),
                    _ => parser.extendedtime().map(|_| ()),
                }
            });
            if matches {
                let to = self.peek(0) == Kind::To;
                self.consume();
                match self.peek(0) {
                    Kind::Events | Kind::LParen => {
                        span.end_event = Some(self.variabletime()?);
                    }
                    _ => {
                        let mut end = self.extendedtime()?;
                        if end < span.start {
                            if !self.strict || !self.strict_time {
                                end += 24 * 60;
                            } else {
                                return Err(
                                    self.message_error_next("earlier_than_time", &[])
                                );
                            }
                        }
                        span.end = end;
                    }
                }
                if self.strict && to {
                    return Err(self.message_error_next("to_instead_of_dash", &[]));
                }
                if self.peek(0) == Kind::Plus {
                    self.consume();
                    end_plus = true;
                } else if self.peek(0) == Kind::Slash {
                    span.interval = self.interval()?;
                }
            }
        }
        span.open_ended = start_plus || end_plus;
        Ok(span)
    }

    fn variabletime(&mut self) -> Result<VariableTime, OhError> {
        if self.peek(0) == Kind::Events {
            let event = self.consume();
            return Ok(VariableTime {
                event: Event::get_value(&event.image),
                offset: 0,
            });
        }
        self.expect(Kind::LParen, &[&[Kind::LParen]])?;
        let event = self.expect(Kind::Events, &[&[Kind::Events]])?;
        let negative = match self.peek(0) {
            Kind::Plus => {
                self.consume();
                false
            }
            Kind::Hyphen => {
                self.consume();
                true
            }
            _ => {
                return Err(self.expected_error(vec![vec![Kind::Plus], vec![Kind::Hyphen]]));
            }
        };
        let offset = self.time()?;
        self.expect(Kind::RParen, &[&[Kind::RParen]])?;
        Ok(VariableTime {
            event: Event::get_value(&event.image),
            offset: if negative { -offset } else { offset },
        })
    }

    fn interval(&mut self) -> Result<i32, OhError> {
        self.expect(Kind::Slash, &[&[Kind::Slash]])?;
        if self.lookahead_hours_minutes() {
            let hours = self.hours()?;
            let minutes = self.minutes()?;
            Ok(hours.image.parse::<i32>().unwrap() * 60 + minutes.image.parse::<i32>().unwrap())
        } else {
            let number = self.number()?;
            Ok(number.image.parse().unwrap())
        }
    }

    fn lookahead_hours_minutes(&self) -> bool {
        self.peek(0) == Kind::Number
            && self.between(0, 0, 24)
            && matches!(self.peek(1), Kind::Colon | Kind::Stop | Kind::H)
            && self.peek(2) == Kind::Number
            && self.between(2, 0, 59)
            && (self.image(2).len() >= 2 || self.image(2) == "0")
    }

    fn hours(&mut self) -> Result<Token, OhError> {
        if self.peek(0) == Kind::Number && self.between(0, 0, 24) {
            Ok(self.consume())
        } else {
            Err(self.expected_error(vec![vec![Kind::Number]]))
        }
    }

    fn minutes(&mut self) -> Result<Token, OhError> {
        let delimiter = match self.peek(0) {
            Kind::Colon | Kind::Stop | Kind::H => self.consume(),
            _ => {
                return Err(self.expected_error(vec![
                    vec![Kind::Colon],
                    vec![Kind::Stop],
                    vec![Kind::H],
                ]));
            }
        };
        if !(self.peek(0) == Kind::Number
            && self.between(0, 0, 59)
            && (self.image(0).len() >= 2 || self.image(0) == "0"))
        {
            return Err(self.expected_error(vec![vec![Kind::Number]]));
        }
        let minutes = self.consume();
        if self.strict
            && (minutes.image.len() != 2
                || delimiter.kind != Kind::Colon
                || minutes.preceded_by_ws
                || delimiter.preceded_by_ws)
        {
            return Err(self.message_error_next("invalid_minutes", &[]));
        }
        Ok(minutes)
    }

    fn number(&mut self) -> Result<Token, OhError> {
        if self.peek(0) == Kind::Number && self.equals_or_more(0, 1) {
            Ok(self.consume())
        } else {
            Err(self.expected_error(vec![vec![Kind::Number]]))
        }
    }

    fn one2five(&mut self) -> Result<Token, OhError> {
        if self.peek(0) == Kind::Number && self.between(0, 1, 5) {
            Ok(self.consume())
        } else {
            Err(self.expected_error(vec![vec![Kind::Number]]))
        }
    }

    fn time(&mut self) -> Result<i32, OhError> {
        let hours = self.hours()?;
        let minutes = if self.lookahead_ok(|parser| parser.minutes().map(|_| ())) {
            Some(self.minutes()?)
        } else {
            None
        };
        let ampm = if matches!(self.peek(0), Kind::Am | Kind::Pm) {
            Some(self.ampm()?)
        } else {
            None
        };
        if self.strict && minutes.is_none() {
            return Err(OhError::Message {
                key: "hours_without_minutes".to_string(),
                args: Vec::new(),
                line: -1,
                column: -1,
            });
        }
        let mut result: i32 = minutes
            .as_ref()
            .map(|token| token.image.parse::<i32>().unwrap())
            .unwrap_or(0);
        result += hours.image.parse::<i32>().unwrap() * 60;
        match ampm {
            Some(Ampm::Pm) if result < 720 => result += 720,
            Some(Ampm::Am) if (720..780).contains(&result) => result -= 720,
            _ => {}
        }
        Ok(result)
    }

    fn extendedtime(&mut self) -> Result<i32, OhError> {
        if !(self.peek(0) == Kind::Number && self.between(0, 0, 48)) {
            return Err(self.expected_error(vec![vec![Kind::Number]]));
        }
        let hours = self.consume();
        let minutes = if self.lookahead_ok(|parser| parser.minutes().map(|_| ())) {
            Some(self.minutes()?)
        } else {
            None
        };
        let ampm = if matches!(self.peek(0), Kind::Am | Kind::Pm) {
            Some(self.ampm()?)
        } else {
            None
        };
        if self.strict && minutes.is_none() {
            return Err(OhError::Message {
                key: "hours_without_minutes".to_string(),
                args: Vec::new(),
                line: -1,
                column: -1,
            });
        }
        let mut result: i32 = minutes
            .as_ref()
            .map(|token| token.image.parse::<i32>().unwrap())
            .unwrap_or(0);
        result += hours.image.parse::<i32>().unwrap() * 60;
        match ampm {
            Some(Ampm::Pm) if result < 720 => result += 720,
            Some(Ampm::Am) if (720..780).contains(&result) => result -= 720,
            _ => {}
        }
        Ok(result)
    }

    fn ampm(&mut self) -> Result<Ampm, OhError> {
        let token = match self.peek(0) {
            Kind::Am | Kind::Pm => self.consume(),
            _ => {
                return Err(self.expected_error(vec![vec![Kind::Am], vec![Kind::Pm]]));
            }
        };
        if self.strict {
            return Err(self.message_error_next("found", &[&token.image]));
        }
        Ok(if token.kind == Kind::Am {
            Ampm::Am
        } else {
            Ampm::Pm
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ampm {
    Am,
    Pm,
}

fn starts_holiday_at(parser: &Parser, offset: usize) -> bool {
    parser.peek(offset) == Kind::Holidays
}

fn starts_weekday_at(parser: &Parser, offset: usize) -> bool {
    matches!(
        parser.peek(offset),
        Kind::Weekday | Kind::Weekday3 | Kind::WeekdayDe
    )
}

impl WeekRange {
    fn new() -> WeekRange {
        WeekRange {
            start_week: UNDEFINED_WEEK,
            end_week: UNDEFINED_WEEK,
            interval: 0,
        }
    }
}

impl YearRange {
    fn new() -> YearRange {
        YearRange {
            start_year: UNDEFINED_YEAR,
            end_year: UNDEFINED_YEAR,
            interval: 0,
            open_ended: false,
        }
    }
}
