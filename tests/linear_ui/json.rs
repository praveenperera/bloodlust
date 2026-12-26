//! Smallest strict JSON reader that covers Cargo messages, so the suite needs no dependency

use std::{iter::Peekable, str::Chars};

/// A parsed JSON value
#[derive(Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// Every number in the fields read here is an unsigned integer, others keep their text
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// Parses one complete document
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut parser = Parser {
            rest: text.chars().peekable(),
        };
        let value = parser.value()?;
        parser.skip_space();

        match parser.rest.next() {
            None => Ok(value),
            Some(extra) => Err(format!("unexpected `{extra}` after the document")),
        }
    }

    /// Reads a required field
    pub fn field(&self, name: &str) -> Result<&Self, String> {
        let Self::Object(fields) = self else {
            return Err(format!("expected an object with `{name}`, found {self:?}"));
        };

        fields
            .iter()
            .find_map(|(key, value)| (key == name).then_some(value))
            .ok_or_else(|| format!("missing field `{name}`"))
    }

    pub fn text(&self) -> Result<&str, String> {
        match self {
            Self::String(text) => Ok(text),
            other => Err(format!("expected a string, found {other:?}")),
        }
    }

    pub fn bool(&self) -> Result<bool, String> {
        match self {
            Self::Bool(value) => Ok(*value),
            other => Err(format!("expected a boolean, found {other:?}")),
        }
    }

    pub fn index(&self) -> Result<usize, String> {
        match self {
            Self::Number(digits) => digits.parse().map_err(|error| format!("{digits}: {error}")),
            other => Err(format!("expected a number, found {other:?}")),
        }
    }

    pub fn items(&self) -> Result<&[Self], String> {
        match self {
            Self::Array(items) => Ok(items),
            other => Err(format!("expected an array, found {other:?}")),
        }
    }

    /// Separates an explicit null from a value
    pub fn non_null(&self) -> Option<&Self> {
        (*self != Self::Null).then_some(self)
    }
}

struct Parser<'a> {
    rest: Peekable<Chars<'a>>,
}

impl Parser<'_> {
    fn value(&mut self) -> Result<Json, String> {
        self.skip_space();

        match self.rest.peek() {
            Some('{') => self.object(),
            Some('[') => self.array(),
            Some('"') => self.string().map(Json::String),
            Some('n') => self.literal("null", Json::Null),
            Some('t') => self.literal("true", Json::Bool(true)),
            Some('f') => self.literal("false", Json::Bool(false)),
            Some('-' | '0'..='9') => Ok(self.number()),
            other => Err(format!("expected a value, found {other:?}")),
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.expect('{')?;
        let mut fields = Vec::new();
        if self.eat('}') {
            return Ok(Json::Object(fields));
        }

        loop {
            self.skip_space();
            let key = self.string()?;
            self.expect(':')?;
            fields.push((key, self.value()?));

            if !self.eat(',') {
                self.expect('}')?;
                return Ok(Json::Object(fields));
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        self.expect('[')?;
        let mut items = Vec::new();
        if self.eat(']') {
            return Ok(Json::Array(items));
        }

        loop {
            items.push(self.value()?);

            if !self.eat(',') {
                self.expect(']')?;
                return Ok(Json::Array(items));
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect('"')?;
        let mut text = String::new();

        loop {
            match self.next()? {
                '"' => return Ok(text),
                '\\' => text.push(self.escape()?),
                character => text.push(character),
            }
        }
    }

    fn escape(&mut self) -> Result<char, String> {
        Ok(match self.next()? {
            character @ ('"' | '\\' | '/') => character,
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let digits = (0..4).map(|_| self.next()).collect::<Result<String, _>>()?;
                let code = u32::from_str_radix(&digits, 16)
                    .map_err(|error| format!("\\u{digits}: {error}"))?;

                // Cargo writes such characters directly, so a surrogate pair is not expected
                char::from_u32(code).ok_or_else(|| format!("\\u{digits} is not a character"))?
            }
            other => return Err(format!("unknown escape `\\{other}`")),
        })
    }

    fn number(&mut self) -> Json {
        let mut digits = String::new();
        while let Some(digit) = self
            .rest
            .next_if(|next| matches!(next, '0'..='9' | '-' | '+' | '.' | 'e' | 'E'))
        {
            digits.push(digit);
        }

        Json::Number(digits)
    }

    fn literal(&mut self, name: &str, value: Json) -> Result<Json, String> {
        for expected in name.chars() {
            let found = self.next()?;
            if found != expected {
                return Err(format!("expected `{name}`, found `{found}`"));
            }
        }

        Ok(value)
    }

    fn expect(&mut self, expected: char) -> Result<(), String> {
        self.skip_space();

        match self.next()? {
            found if found == expected => Ok(()),
            found => Err(format!("expected `{expected}`, found `{found}`")),
        }
    }

    fn eat(&mut self, expected: char) -> bool {
        self.skip_space();
        self.rest.next_if_eq(&expected).is_some()
    }

    fn next(&mut self) -> Result<char, String> {
        self.rest.next().ok_or_else(|| "unexpected end".to_owned())
    }

    fn skip_space(&mut self) {
        while self.rest.next_if(char::is_ascii_whitespace).is_some() {}
    }
}
