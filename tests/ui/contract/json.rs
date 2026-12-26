//! Reader for the JSON lines of Cargo, so that the public crate needs no JSON dependency

use std::{collections::BTreeMap, iter::Peekable, str::Chars};

/// A parsed JSON value
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl Json {
    /// Parses one complete document
    ///
    /// # Panics
    ///
    /// Panics on malformed input, because Cargo then broke its own protocol
    pub fn parse(source: &str) -> Self {
        let mut parser = Parser(source.chars().peekable());
        let value = parser.value();
        parser.skip_whitespace();
        assert_eq!(parser.0.next(), None, "text after the JSON value: {source}");

        value
    }

    /// Returns a field that must exist
    #[track_caller]
    pub fn field(&self, name: &str) -> &Self {
        let Self::Object(fields) = self else {
            panic!("expected an object with `{name}`, found {self:?}");
        };

        fields
            .get(name)
            .unwrap_or_else(|| panic!("missing `{name}` in {self:?}"))
    }

    /// Returns the text of a string, or `None` for null
    #[track_caller]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            Self::Null => None,
            _ => panic!("expected a string, found {self:?}"),
        }
    }

    /// Returns the elements of an array
    #[track_caller]
    pub fn elements(&self) -> &[Self] {
        match self {
            Self::Array(elements) => elements,
            _ => panic!("expected an array, found {self:?}"),
        }
    }
}

struct Parser<'a>(Peekable<Chars<'a>>);

impl Parser<'_> {
    fn value(&mut self) -> Json {
        self.skip_whitespace();
        match *self.0.peek().expect("a JSON value") {
            '{' => self.object(),
            '[' => self.array(),
            '"' => Json::String(self.string()),
            _ => self.scalar(),
        }
    }

    fn object(&mut self) -> Json {
        let mut fields = BTreeMap::new();
        self.expect('{');
        while !self.closes('}') {
            self.skip_whitespace();
            let name = self.string();
            self.skip_whitespace();
            self.expect(':');
            let value = self.value();
            fields.insert(name, value);
        }

        Json::Object(fields)
    }

    fn array(&mut self) -> Json {
        let mut elements = Vec::new();
        self.expect('[');
        while !self.closes(']') {
            elements.push(self.value());
        }

        Json::Array(elements)
    }

    /// Consumes the separator before the next element, or the end of the collection
    fn closes(&mut self, end: char) -> bool {
        self.skip_whitespace();
        self.0.next_if_eq(&',');

        self.0.next_if_eq(&end).is_some()
    }

    fn string(&mut self) -> String {
        let mut text = Vec::new();
        self.expect('"');
        loop {
            match self.0.next().expect("a closing quote") {
                '"' => break,
                '\\' => match self.0.next().expect("an escape") {
                    'b' => text.push(0x08),
                    'f' => text.push(0x0c),
                    'n' => text.push(u16::from(b'\n')),
                    'r' => text.push(u16::from(b'\r')),
                    't' => text.push(u16::from(b'\t')),
                    'u' => {
                        let digits: String = self.0.by_ref().take(4).collect();
                        text.push(u16::from_str_radix(&digits, 16).expect("four hex digits"));
                    }
                    plain => text.extend(plain.encode_utf16(&mut [0; 2]).iter()),
                },
                plain => text.extend(plain.encode_utf16(&mut [0; 2]).iter()),
            }
        }

        // escapes outside the basic plane arrive as surrogate pairs
        String::from_utf16(&text).expect("valid text")
    }

    fn scalar(&mut self) -> Json {
        let mut word = String::new();
        while let Some(next) = self
            .0
            .next_if(|next| next.is_ascii_alphanumeric() || "+-.".contains(*next))
        {
            word.push(next);
        }

        match word.as_str() {
            "null" => Json::Null,
            "true" => Json::Bool(true),
            "false" => Json::Bool(false),
            number => Json::Number(number.parse().expect("a JSON number")),
        }
    }

    fn expect(&mut self, expected: char) {
        assert_eq!(self.0.next(), Some(expected), "malformed JSON");
    }

    fn skip_whitespace(&mut self) {
        while self.0.next_if(char::is_ascii_whitespace).is_some() {}
    }
}
