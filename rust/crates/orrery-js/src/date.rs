//! `Date`: a moment is an `i64` of milliseconds since 1970, as `Date.now()` gives.

use jiff::tz::TimeZone;

/// The furthest a `Date` reaches on either side of 1970.
pub const MAX_TIME: i64 = 8_640_000_000_000_000;

const DAY: i64 = 86_400_000;

/// `Date.now()`.
pub fn now() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(since) => i64::try_from(since.as_millis()).unwrap_or(MAX_TIME),
        Err(before) => -i64::try_from(before.duration().as_millis()).unwrap_or(MAX_TIME),
    }
}

/// `new Date(time).toISOString()`: always milliseconds and `Z`. A time past [`MAX_TIME`], where
/// JavaScript throws, is clamped to it.
pub fn to_iso_string(time: i64) -> String {
    let time = time.clamp(-MAX_TIME, MAX_TIME);
    let (year, month, day) = civil(time.div_euclid(DAY));
    let rest = time.rem_euclid(DAY);
    let year = match year {
        0..=9999 => format!("{year:04}"),
        _ => format!("{}{:06}", if year < 0 { '-' } else { '+' }, year.abs()),
    };
    let (hour, minute) = (rest / 3_600_000, rest / 60_000 % 60);
    format!(
        "{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{:02}.{:03}Z",
        rest / 1000 % 60,
        rest % 1000
    )
}

/// `new Date().toISOString()`.
pub fn now_iso() -> String {
    to_iso_string(now())
}

/// `Date.parse(text)`; `None` for `NaN`. It takes everything V8 takes: the ISO form, and the older
/// free forms such as `Dec 25, 2026 10:00 PST`. A form without a zone is local time, except a bare
/// ISO date, which is UTC.
pub fn parse(text: &str) -> Option<i64> {
    let mut parser = Parser {
        scanner: Scanner::new(text),
        ..Parser::default()
    };
    parser.run()
}

/// The days since 1970 of a date in the proleptic Gregorian calendar. `month` is 1 to 12.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn civil(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// A civil time in the machine's zone, as UTC. A time a clock change skips moves forward and one it
/// repeats is the first of the two, as JavaScript has it.
fn local_to_utc(time: i64) -> Option<i64> {
    let zone = TimeZone::system();
    let (year, month, day) = civil(time.div_euclid(DAY));
    let rest = time.rem_euclid(DAY);
    // The zone library ends at year 9999. The calendar repeats every 400 years and zones no longer change.
    const CYCLE: i64 = 146_097 * DAY;
    let cycles = match year {
        9999.. => (year - 9000) / 400,
        ..=-9999 => (year + 9000) / 400,
        _ => 0,
    };
    let year = year - cycles * 400;
    let civil = jiff::civil::DateTime::new(
        i16::try_from(year).ok()?,
        month as i8,
        day as i8,
        (rest / 3_600_000) as i8,
        (rest / 60_000 % 60) as i8,
        (rest / 1000 % 60) as i8,
        (rest % 1000 * 1_000_000) as i32,
    )
    .ok()?;
    zone.to_ambiguous_timestamp(civil)
        .compatible()
        .ok()
        .map(|time| time.as_millisecond() + cycles * CYCLE)
}

// What follows is V8's date parser (src/date/dateparser-inl.h), token by token, because what the
// older forms mean is whatever it does.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    End,
    Number { value: i64, length: usize },
    Symbol(char),
    Space,
    Word(Word),
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Word {
    Month(i64),
    HalfDay(i64),
    Zone(i64),
    /// `Z` itself, which is also the zone 0.
    Zulu,
    TimeSeparator,
    Other,
}

#[derive(Default)]
struct Scanner {
    chars: Vec<char>,
    at: usize,
    peeked: Option<Token>,
}

const SIGNIFICANT: usize = 9;

impl Scanner {
    fn new(text: &str) -> Self {
        let mut scanner = Self {
            chars: text.chars().collect(),
            at: 0,
            peeked: None,
        };
        scanner.peeked = Some(scanner.scan());
        scanner
    }

    fn peek(&self) -> Token {
        self.peeked.unwrap_or(Token::End)
    }

    fn next(&mut self) -> Token {
        let token = self.peek();
        self.peeked = Some(self.scan());
        token
    }

    fn skip(&mut self, symbol: char) -> bool {
        let found = self.peek() == Token::Symbol(symbol);
        if found {
            self.next();
        }
        found
    }

    fn char(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn scan(&mut self) -> Token {
        let start = self.at;
        let Some(char) = self.char() else { return Token::End };
        if char.is_ascii_digit() {
            while self.char() == Some('0') {
                self.at += 1;
            }
            let (mut value, mut digits) = (0_i64, 0);
            while let Some(digit) = self.char().and_then(|char| char.to_digit(10)) {
                if digits < SIGNIFICANT {
                    value = value * 10 + i64::from(digit);
                }
                digits += 1;
                self.at += 1;
            }
            return Token::Number {
                value,
                length: self.at - start,
            };
        }
        if matches!(char, ':' | '-' | '+' | '.' | ')') {
            self.at += 1;
            return Token::Symbol(char);
        }
        let in_word = |char: char| char >= 'A' && !crate::string::is_space(char);
        if in_word(char) {
            while self.char().is_some_and(in_word) {
                self.at += 1;
            }
            return Token::Word(word(&self.chars[start..self.at]));
        }
        if crate::string::is_space(char) {
            self.at += 1;
            return Token::Space;
        }
        if char == '(' {
            let mut depth = 0;
            while let Some(char) = self.char() {
                match char {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                self.at += 1;
                if depth == 0 {
                    break;
                }
            }
            return Token::Unknown;
        }
        self.at += 1;
        Token::Unknown
    }
}

fn word(chars: &[char]) -> Word {
    let prefix: String = chars.iter().take(3).map(char::to_ascii_lowercase).collect();
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    // Only a month may be longer than its keyword.
    if let Some(month) = MONTHS.iter().position(|month| *month == prefix) {
        return Word::Month(month as i64 + 1);
    }
    if chars.len() > 3 {
        return Word::Other;
    }
    match prefix.as_str() {
        "am" => Word::HalfDay(0),
        "pm" => Word::HalfDay(12),
        "z" => Word::Zulu,
        "ut" | "utc" | "gmt" => Word::Zone(0),
        "cdt" | "est" => Word::Zone(-5),
        "cst" | "mdt" => Word::Zone(-6),
        "edt" => Word::Zone(-4),
        "mst" | "pdt" => Word::Zone(-7),
        "pst" => Word::Zone(-8),
        "t" => Word::TimeSeparator,
        _ => Word::Other,
    }
}

#[derive(Default)]
struct Parser {
    scanner: Scanner,
    day: Vec<i64>,
    month_name: Option<i64>,
    iso: bool,
    time: Vec<i64>,
    half_day: Option<i64>,
    zone_sign: Option<i64>,
    zone_hour: Option<i64>,
    zone_minute: Option<i64>,
}

fn milliseconds(value: i64, length: usize) -> i64 {
    match length {
        1 => value * 100,
        2 => value * 10,
        _ => value / 10_i64.pow((length.min(SIGNIFICANT) - 3) as u32),
    }
}

impl Parser {
    fn run(&mut self) -> Option<i64> {
        let first = self.iso()?;
        self.legacy(first)?;
        self.finish()
    }

    fn set_zone(&mut self, hours: i64) {
        self.zone_sign = Some(if hours < 0 { -1 } else { 1 });
        self.zone_hour = Some(hours.abs());
        self.zone_minute = Some(0);
    }

    fn fixed(&self, digits: usize) -> Option<i64> {
        match self.scanner.peek() {
            Token::Number { value, length } if length == digits => Some(value),
            _ => None,
        }
    }

    /// A two-digit number in range, taken.
    fn two(&mut self, range: std::ops::RangeInclusive<i64>) -> Option<i64> {
        let value = self.fixed(2).filter(|value| range.contains(value))?;
        self.scanner.next();
        Some(value)
    }

    /// Reads an ISO date and time. Gives the token the older parser goes on with, which is
    /// [`Token::End`] when all was read; `None` when the text is wrong either way.
    fn iso(&mut self) -> Option<Token> {
        if let sign @ Token::Symbol(char @ ('+' | '-')) = self.scanner.peek() {
            self.scanner.next();
            let Some(year) = self.fixed(6) else { return Some(sign) };
            self.scanner.next();
            if char == '-' && year == 0 {
                return Some(sign);
            }
            self.day.push(if char == '-' { -year } else { year });
        } else if let Some(year) = self.fixed(4) {
            self.scanner.next();
            self.day.push(year);
        } else {
            return Some(self.scanner.next());
        }
        if self.scanner.skip('-') {
            let Some(month) = self.two(1..=12) else {
                return Some(self.scanner.next());
            };
            self.day.push(month);
            if self.scanner.skip('-') {
                let Some(day) = self.two(1..=31) else {
                    return Some(self.scanner.next());
                };
                self.day.push(day);
            }
        }
        if self.scanner.peek() != Token::Word(Word::TimeSeparator) {
            if self.scanner.peek() != Token::End {
                return Some(self.scanner.next());
            }
        } else {
            self.scanner.next();
            self.iso_time()?;
        }
        if self.zone_hour.is_none() && self.time.is_empty() {
            self.set_zone(0);
        }
        self.iso = true;
        Some(Token::End)
    }

    fn iso_time(&mut self) -> Option<()> {
        let hour = self.two(0..=24)?;
        // 24:00:00.000 is the end of a day; no other time starts with 24.
        let last = if hour == 24 { 0 } else { 59 };
        self.time.push(hour);
        if !self.scanner.skip(':') {
            return None;
        }
        let minute = self.two(0..=last)?;
        self.time.push(minute);
        if self.scanner.skip(':') {
            let second = self.two(0..=last)?;
            self.time.push(second);
            if self.scanner.skip('.') {
                let Token::Number { value, length } = self.scanner.peek() else {
                    return None;
                };
                if hour == 24 && value > 0 {
                    return None;
                }
                self.scanner.next();
                self.time.push(milliseconds(value, length));
            }
        }
        match self.scanner.peek() {
            Token::Word(Word::Zulu) => {
                self.scanner.next();
                self.set_zone(0);
            }
            Token::Symbol(sign @ ('+' | '-')) => {
                self.scanner.next();
                self.zone_sign = Some(if sign == '+' { 1 } else { -1 });
                if let Some(both) = self.fixed(4) {
                    self.scanner.next();
                    if both / 100 > 23 || both % 100 > 59 {
                        return None;
                    }
                    self.zone_hour = Some(both / 100);
                    self.zone_minute = Some(both % 100);
                } else {
                    self.zone_hour = Some(self.two(0..=23)?);
                    if !self.scanner.skip(':') {
                        return None;
                    }
                    self.zone_minute = Some(self.two(0..=59)?);
                }
            }
            _ => {}
        }
        (self.scanner.peek() == Token::End).then_some(())
    }

    fn time_expects(&self, value: i64) -> bool {
        match self.time.len() {
            1 | 2 => (0..60).contains(&value),
            3 => (0..1000).contains(&value),
            _ => false,
        }
    }

    fn finish_time(&mut self, value: i64) {
        self.time.push(value);
        self.time.resize(4, 0);
    }

    fn legacy(&mut self, first: Token) -> Option<()> {
        let mut read_number = !self.day.is_empty();
        let mut token = first;
        while token != Token::End {
            match token {
                Token::Number { value, .. } => {
                    read_number = true;
                    self.legacy_number(value)?;
                }
                Token::Word(Word::HalfDay(offset)) if !self.time.is_empty() => self.half_day = Some(offset),
                Token::Word(Word::Month(month)) => {
                    self.month_name = Some(month);
                    self.scanner.skip('-');
                }
                Token::Word(Word::Zone(hours)) if read_number => self.set_zone(hours),
                Token::Word(Word::Zulu) if read_number => self.set_zone(0),
                Token::Word(_) => {
                    // A word that means nothing may only stand before the first number, apart from it.
                    if read_number || matches!(self.scanner.peek(), Token::Number { .. }) {
                        return None;
                    }
                }
                Token::Symbol(sign @ ('+' | '-'))
                    if !self.time.is_empty() || (self.zone_hour == Some(0) && self.zone_minute == Some(0)) =>
                {
                    self.legacy_offset(sign)?;
                    read_number = true;
                }
                Token::Symbol('+' | '-' | ')') if read_number => return None,
                _ => {}
            }
            token = self.scanner.next();
        }
        Some(())
    }

    fn legacy_number(&mut self, value: i64) -> Option<()> {
        if self.scanner.skip(':') {
            if self.scanner.skip(':') {
                if !self.time.is_empty() {
                    return None;
                }
                self.time.extend([value, 0]);
            } else {
                if self.time.len() >= 4 {
                    return None;
                }
                self.time.push(value);
                self.scanner.skip('.');
            }
        } else if self.scanner.skip('.') && self.time_expects(value) {
            self.time.push(value);
            let Token::Number { value, length } = self.scanner.next() else {
                return None;
            };
            self.finish_time(milliseconds(value, length));
        } else if self.zone_hour.is_some() && self.zone_minute.is_none() && (0..60).contains(&value) {
            self.zone_minute = Some(value);
        } else if self.time_expects(value) {
            self.finish_time(value);
            let next = self.scanner.peek();
            if !matches!(
                next,
                Token::End | Token::Space | Token::Word(Word::Zulu) | Token::Symbol('+' | '-')
            ) {
                return None;
            }
        } else {
            if self.day.len() >= 3 {
                return None;
            }
            self.day.push(value);
            self.scanner.skip('-');
        }
        Some(())
    }

    fn legacy_offset(&mut self, sign: char) -> Option<()> {
        self.zone_sign = Some(if sign == '+' { 1 } else { -1 });
        let (mut value, mut digits) = (0, 0);
        if let Token::Number { value: number, length } = self.scanner.peek() {
            self.scanner.next();
            (value, digits) = (number, length);
        }
        if self.scanner.peek() == Token::Symbol(':') {
            self.zone_hour = Some(value);
            self.zone_minute = None;
        } else if digits == 1 || digits == 2 {
            self.zone_hour = Some(value);
            self.zone_minute = Some(0);
        } else if digits == 3 || digits == 4 {
            self.zone_hour = Some(value / 100);
            self.zone_minute = Some(value % 100);
        } else {
            return None;
        }
        Some(())
    }

    fn finish(&mut self) -> Option<i64> {
        if self.day.is_empty() {
            return None;
        }
        self.day.resize(3, 1);
        let is_day = |day: i64| (1..=31).contains(&day);
        let [a, b, c] = [self.day[0], self.day[1], self.day[2]];
        let (mut year, month, day) = match self.month_name {
            None if self.iso || !is_day(a) => (a, b, c),
            None => (c, a, b),
            Some(month) if !is_day(a) => (a, month, b),
            Some(month) => (b, month, a),
        };
        if !self.iso {
            year += match year {
                0..=49 => 2000,
                50..=99 => 1900,
                _ => 0,
            };
        }
        if !(1..=12).contains(&month) || !is_day(day) {
            return None;
        }
        self.time.resize(4, 0);
        let [mut hour, minute, second, milli] = [self.time[0], self.time[1], self.time[2], self.time[3]];
        if let Some(offset) = self.half_day {
            if !(0..=12).contains(&hour) {
                return None;
            }
            hour = hour % 12 + offset;
        }
        let in_day = (0..24).contains(&hour)
            && (0..60).contains(&minute)
            && (0..60).contains(&second)
            && (0..1000).contains(&milli);
        if !in_day && (hour != 24 || minute > 0 || second > 0 || milli > 0) {
            return None;
        }
        // Past what a `Date` reaches, whatever the rest says.
        if year.abs() > 1_000_000 {
            return None;
        }
        let time = days(year, month, day) * DAY + hour * 3_600_000 + minute * 60_000 + second * 1000 + milli;
        let time = match self.zone_sign {
            Some(sign) => {
                let minutes = self.zone_hour.unwrap_or(0) * 60 + self.zone_minute.unwrap_or(0);
                time - sign * minutes * 60_000
            }
            None => local_to_utc(time)?,
        };
        (time.abs() <= MAX_TIME).then_some(time)
    }
}
