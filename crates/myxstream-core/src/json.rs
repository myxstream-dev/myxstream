//! Configurable strict RFC 8259 parsing for every product JSON boundary.
//!
//! [`Value`] is the input-ordered tree used by the fresh wire and plugin
//! protocol. Machine stores use [`parse_preserving_charged`] to build their
//! `serde_json::Value` directly while retaining arbitrary-precision number
//! spelling. Both paths share this tokenizer, grammar, duplicate detection,
//! limit enforcement, and heap charge.

use std::fmt;
use std::marker::PhantomData;

use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};

const MAX_SAFE_INTEGER: u64 = crate::limits::MAX_SAFE_BINARY64_INTEGER;

/// Hard ceiling for recursive descent. Keeping this independent of a preset
/// prevents a caller-provided limit from turning valid configuration into a
/// process-stack exhaustion risk.
pub const MAX_CONFIGURED_DEPTH: usize = 128;

/// Upper bound on the heap a parse holds, per byte of the frame.
///
/// How it was measured: the parsed tree is exact-sized (every container and
/// string is trimmed to its length when it closes), so its retained heap is
/// fixed by the input's shape. `retained_heap_is_at_most_16_bytes_per_input_byte`
/// walks the tree's capacities for the densest shapes (`[0,0,…]`,
/// `[[0],[0],…]`, `[{},…]`, `[{"":0},…]`, `["",…]`, deep nesting) and finds
/// at most 16 B per input byte: one 32-byte `Value` per two input bytes. While
/// a container is still open its `Vec` grows by doubling, and a growing
/// reallocation can briefly hold the old buffer beside the new one, so the
/// transient peak is bounded by 3 × 16 = 48 B per input byte.
///
/// The server uses this to bound concurrent large parses:
/// requests are at most `maxRequestBytes` (2 MiB on deckd), so
/// the one permitted large parse peaks at 96 MiB. A client parsing a reply
/// holds no permit: a 16 MiB deckd reply can need up to 768 MiB while it
/// is parsed, bounded only by the client's own reader.
pub const PARSE_BYTES_PER_INPUT_BYTE: usize = 48;

/// Why an input is not strict JSON. The IPC preset maps every grammar
/// variant to `-32700`; other presets retain their
/// boundary-specific error vocabulary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ParseError {
    /// The frame is not UTF-8.
    #[error("frame is not valid UTF-8")]
    Utf8,
    /// The frame is not one JSON text (including empty or whitespace-only
    /// lines and the non-JSON tokens `NaN` and `Infinity`).
    #[error("frame is not valid JSON")]
    Syntax,
    /// An object repeats a member name.
    #[error("an object repeats a member name")]
    DuplicateMember,
    /// A `\u` escape is an unpaired UTF-16 surrogate.
    #[error("unpaired surrogate escape")]
    UnpairedSurrogate,
    /// A number literal overflows binary64.
    #[error("number literal overflows binary64")]
    NumberOverflow,
    /// Containers nest deeper than 128 in the IPC preset.
    #[error("nesting deeper than 128")]
    TooDeep,
    /// The input is longer than the configured byte limit.
    #[error("input byte limit exceeded")]
    InputTooLong,
    /// The configured object-and-array count was exceeded.
    #[error("container limit exceeded")]
    TooManyContainers,
    /// A member name or string value exceeded its configured limit.
    #[error("string limit exceeded")]
    StringTooLong,
    /// The configured root kind was not present.
    #[error("top-level value is not an object")]
    NotAnObject,
    /// The parse would exceed its configured heap budget.
    #[error("heap budget exceeded")]
    Budget,
    /// The supplied limits do not describe a supported parser mode.
    #[error("invalid strict JSON limits")]
    InvalidLimits,
}

/// Which values contribute to the nesting limit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DepthRule {
    /// Count objects and arrays only (the fresh-wire rule).
    Containers,
    /// Count the root as level one and every child value as one level deeper.
    Values,
}

/// Required kind of the top-level JSON value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RootRule {
    /// Any JSON value.
    Any,
    /// A JSON object.
    Object,
}

/// Handling of integer literals outside the binary64 safe integer range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnsafeIntegerPolicy {
    /// Keep the fact that the literal was unsafe in [`Number::UnsafeInt`].
    Flag,
    /// Preserve the literal in a `serde_json::Number` store tree.
    Preserve,
}

/// Number-specific admission policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NumberPolicy {
    /// Unsafe integer handling.
    pub unsafe_integers: UnsafeIntegerPolicy,
}

/// Limits and policies for one strict JSON boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    /// Maximum input bytes.
    pub max_bytes: usize,
    /// Maximum nesting under [`Limits::depth_rule`]. Values above
    /// [`MAX_CONFIGURED_DEPTH`] are invalid: recursive descent is capped at
    /// 128 to keep caller configuration from risking the process stack.
    pub max_depth: usize,
    /// How nesting is counted.
    pub depth_rule: DepthRule,
    /// Maximum total objects plus arrays.
    pub max_containers: usize,
    /// Maximum decoded Unicode scalar values in names and ordinary strings.
    pub max_string_chars: usize,
    /// Maximum UTF-8 bytes in a `data:` string value. `None` gives no exception.
    pub max_data_string_bytes: Option<usize>,
    /// Required root kind.
    pub root: RootRule,
    /// Number policy.
    pub numbers: NumberPolicy,
    /// Maximum charged heap during parsing.
    pub max_heap_bytes: usize,
}

impl Limits {
    /// The accepted fresh-wire preset.
    pub const IPC: Self = Self {
        max_bytes: usize::MAX,
        max_depth: 128,
        depth_rule: DepthRule::Containers,
        max_containers: usize::MAX,
        max_string_chars: usize::MAX,
        max_data_string_bytes: None,
        root: RootRule::Any,
        numbers: NumberPolicy {
            unsafe_integers: UnsafeIntegerPolicy::Flag,
        },
        max_heap_bytes: usize::MAX,
    };
}

/// The running heap charge of one parse and any typed decode that follows.
#[derive(Debug)]
pub struct Budget {
    limit: usize,
    used: usize,
    peak: usize,
    admitted_peak: usize,
}

impl Budget {
    /// Creates a budget of `limit` charged bytes.
    #[must_use]
    pub const fn new(limit: usize) -> Self {
        Self {
            limit,
            used: 0,
            peak: 0,
            admitted_peak: 0,
        }
    }

    /// Highest total charged so far.
    #[must_use]
    pub const fn peak(&self) -> usize {
        self.peak
    }

    /// Highest charge admitted before its allocation was made. The charge
    /// that first crosses the limit is visible through [`Budget::peak`] but
    /// is not admitted and therefore is excluded here.
    #[must_use]
    pub const fn admitted_peak(&self) -> usize {
        self.admitted_peak
    }

    /// Charges an allocation before it is made.
    ///
    /// # Errors
    ///
    /// [`ParseError::Budget`] when the allocation would exceed the limit.
    pub fn charge(&mut self, bytes: usize) -> Result<(), ParseError> {
        self.used = self.used.saturating_add(alloc_cost(bytes));
        self.peak = self.peak.max(self.used);
        if self.used > self.limit {
            Err(ParseError::Budget)
        } else {
            self.admitted_peak = self.admitted_peak.max(self.used);
            Ok(())
        }
    }

    /// Releases a previously charged allocation after it is freed.
    pub fn release(&mut self, bytes: usize) {
        self.used = self.used.saturating_sub(alloc_cost(bytes));
    }
}

const fn alloc_cost(bytes: usize) -> usize {
    if bytes == 0 {
        return 0;
    }
    let chunk = bytes.saturating_add(23) & !15;
    if chunk < 32 { 32 } else { chunk }
}

/// One parsed JSON value. Objects keep their members in input order.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number, classified by its literal.
    Number(Number),
    /// A string.
    String(String),
    /// An array.
    Array(Vec<Value>),
    /// An object, members in input order (names are unique).
    Object(Vec<(String, Value)>),
}

/// A JSON number, classified by its literal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Number {
    /// A literal without fraction or exponent, within `±(2^53 − 1)`.
    Int(i64),
    /// A literal without fraction or exponent outside `±(2^53 − 1)` that is
    /// still finite in binary64. Admissible JSON, but never a valid wire
    /// value (W4): decoding it reports `out_of_range`.
    UnsafeInt,
    /// A literal with a fraction or an exponent; always finite.
    Float(f64),
}

impl Value {
    /// The member named `name`, when `self` is an object.
    #[must_use]
    pub fn member(&self, name: &str) -> Option<&Value> {
        match self {
            Self::Object(members) => members
                .iter()
                .find_map(|(key, value)| (key == name).then_some(value)),
            _ => None,
        }
    }
}

/// Parses one frame (without its `\n`) as one strict JSON text.
///
/// # Errors
///
/// Returns why the bytes are not one strict JSON text.
pub fn parse(frame: &[u8]) -> Result<Value, ParseError> {
    parse_with(frame, Limits::IPC)
}

/// Parses into the ordered value tree under `limits`.
///
/// # Errors
///
/// Returns the first grammar, policy, or resource limit broken.
pub fn parse_with(frame: &[u8], limits: Limits) -> Result<Value, ParseError> {
    parse_charged(frame, limits, &mut Budget::new(limits.max_heap_bytes))
}

/// [`parse_with`] while retaining the charge for a following typed decode.
///
/// # Errors
///
/// Returns the first grammar, policy, or resource limit broken.
pub fn parse_charged(
    frame: &[u8],
    limits: Limits,
    budget: &mut Budget,
) -> Result<Value, ParseError> {
    validate_limits(limits, UnsafeIntegerPolicy::Flag)?;
    parse_as::<Ordered>(frame, limits, budget)
}

/// Parses directly into a `serde_json::Value`, preserving number spelling.
/// The preset must use [`UnsafeIntegerPolicy::Preserve`].
///
/// # Errors
///
/// Returns the first grammar, policy, or resource limit broken.
pub fn parse_preserving_charged(
    frame: &[u8],
    limits: Limits,
    budget: &mut Budget,
) -> Result<serde_json::Value, ParseError> {
    validate_limits(limits, UnsafeIntegerPolicy::Preserve)?;
    parse_as::<Preserving>(frame, limits, budget)
}

fn validate_limits(limits: Limits, output_policy: UnsafeIntegerPolicy) -> Result<(), ParseError> {
    if limits.max_depth > MAX_CONFIGURED_DEPTH || limits.numbers.unsafe_integers != output_policy {
        return Err(ParseError::InvalidLimits);
    }
    Ok(())
}

fn parse_as<B: Build>(
    frame: &[u8],
    limits: Limits,
    budget: &mut Budget,
) -> Result<B::Value, ParseError> {
    if frame.len() > limits.max_bytes {
        return Err(ParseError::InputTooLong);
    }
    let text = std::str::from_utf8(frame).map_err(|_| ParseError::Utf8)?;
    let mut parser = Parser::<B> {
        text,
        pos: 0,
        containers: 0,
        limits,
        budget,
        marker: PhantomData,
    };
    parser.skip_whitespace();
    let initial_level = usize::from(limits.depth_rule == DepthRule::Values);
    let value = parser.value(initial_level)?;
    parser.skip_whitespace();
    if parser.pos != text.len() {
        return Err(ParseError::Syntax);
    }
    if limits.root == RootRule::Object && !B::is_object(&value) {
        return Err(ParseError::NotAnObject);
    }
    Ok(value)
}

trait Build {
    type Value;

    fn null() -> Self::Value;
    fn bool(value: bool) -> Self::Value;
    fn string(value: String) -> Self::Value;
    fn number(
        literal: &str,
        is_float: bool,
        policy: UnsafeIntegerPolicy,
        budget: &mut Budget,
    ) -> Result<Self::Value, ParseError>;
    fn array(items: Vec<Self::Value>) -> Self::Value;
    fn object(
        members: Vec<(String, Self::Value)>,
        budget: &mut Budget,
    ) -> Result<Self::Value, ParseError>;
    fn is_object(value: &Self::Value) -> bool;
}

struct Ordered;

impl Build for Ordered {
    type Value = Value;

    fn null() -> Value {
        Value::Null
    }

    fn bool(value: bool) -> Value {
        Value::Bool(value)
    }

    fn string(value: String) -> Value {
        Value::String(value)
    }

    fn number(
        literal: &str,
        is_float: bool,
        policy: UnsafeIntegerPolicy,
        _budget: &mut Budget,
    ) -> Result<Value, ParseError> {
        let finite = || match literal.parse::<f64>() {
            Ok(value) if value.is_finite() => Ok(value),
            Ok(_) => Err(ParseError::NumberOverflow),
            Err(_) => Err(ParseError::Syntax),
        };
        if is_float {
            return finite().map(|value| Value::Number(Number::Float(value)));
        }
        match literal.parse::<i64>() {
            Ok(value) if value.unsigned_abs() <= MAX_SAFE_INTEGER => {
                Ok(Value::Number(Number::Int(value)))
            }
            _ => {
                finite()?;
                match policy {
                    UnsafeIntegerPolicy::Flag => Ok(Value::Number(Number::UnsafeInt)),
                    UnsafeIntegerPolicy::Preserve => Err(ParseError::InvalidLimits),
                }
            }
        }
    }

    fn array(items: Vec<Value>) -> Value {
        Value::Array(items)
    }

    fn object(mut members: Vec<(String, Value)>, budget: &mut Budget) -> Result<Value, ParseError> {
        if has_duplicate_key(&members, budget)? {
            return Err(ParseError::DuplicateMember);
        }
        trim(&mut members, budget)?;
        Ok(Value::Object(members))
    }

    fn is_object(value: &Value) -> bool {
        matches!(value, Value::Object(_))
    }
}

struct Preserving;

impl Build for Preserving {
    type Value = serde_json::Value;

    fn null() -> Self::Value {
        serde_json::Value::Null
    }

    fn bool(value: bool) -> Self::Value {
        serde_json::Value::Bool(value)
    }

    fn string(value: String) -> Self::Value {
        serde_json::Value::String(value)
    }

    fn number(
        literal: &str,
        _is_float: bool,
        _policy: UnsafeIntegerPolicy,
        budget: &mut Budget,
    ) -> Result<Self::Value, ParseError> {
        let held = literal.len().saturating_mul(2).max(16);
        budget.charge(held)?;
        budget.charge(held)?;
        let canonical = if literal == "-0" { "0" } else { literal };
        let number = canonical
            .parse::<serde_json::Number>()
            .map_err(|_| ParseError::Syntax)?;
        budget.release(held);
        if number.as_f64().is_none() {
            return Err(ParseError::NumberOverflow);
        }
        Ok(serde_json::Value::Number(number))
    }

    fn array(items: Vec<Self::Value>) -> Self::Value {
        serde_json::Value::Array(items)
    }

    fn object(
        members: Vec<(String, Self::Value)>,
        budget: &mut Budget,
    ) -> Result<Self::Value, ParseError> {
        let count = members.len();
        if count == 0 {
            return Ok(serde_json::Value::Object(serde_json::Map::new()));
        }
        let buckets = index_buckets(count);
        budget.charge(count.saturating_mul(size_of::<(u64, String, serde_json::Value)>()))?;
        budget.charge(
            buckets
                .saturating_mul(size_of::<usize>() + 1)
                .saturating_add(16),
        )?;
        let held = members.capacity();
        let mut map = serde_json::Map::with_capacity(count);
        for (key, value) in members {
            let serde_json::map::Entry::Vacant(entry) = map.entry(key) else {
                return Err(ParseError::DuplicateMember);
            };
            entry.insert(value);
        }
        budget.release(held.saturating_mul(size_of::<(String, serde_json::Value)>()));
        Ok(serde_json::Value::Object(map))
    }

    fn is_object(value: &Self::Value) -> bool {
        value.is_object()
    }
}

fn index_buckets(members: usize) -> usize {
    match members {
        0 => 0,
        1..=3 => 4,
        4..=7 => 8,
        _ => (members.saturating_mul(8) / 7).next_power_of_two(),
    }
}

struct Parser<'a, 'b, B> {
    text: &'a str,
    pos: usize,
    containers: usize,
    limits: Limits,
    budget: &'b mut Budget,
    marker: PhantomData<B>,
}

impl<B: Build> Parser<'_, '_, B> {
    fn rest(&self) -> &[u8] {
        self.text.as_bytes().get(self.pos..).unwrap_or_default()
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos = self.pos.saturating_add(1);
        Some(byte)
    }

    fn skip_whitespace(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.next_byte();
        }
    }

    fn literal(&mut self, literal: &[u8], value: B::Value) -> Result<B::Value, ParseError> {
        if !self.rest().starts_with(literal) {
            return Err(ParseError::Syntax);
        }
        self.pos = self.pos.saturating_add(literal.len());
        Ok(value)
    }

    fn value(&mut self, level: usize) -> Result<B::Value, ParseError> {
        if self.limits.depth_rule == DepthRule::Values && level > self.limits.max_depth {
            return Err(ParseError::TooDeep);
        }
        match self.peek() {
            Some(b'{') => self.object(level),
            Some(b'[') => self.array(level),
            Some(b'"') => self.string(StringRole::Value).map(B::string),
            Some(b't') => self.literal(b"true", B::bool(true)),
            Some(b'f') => self.literal(b"false", B::bool(false)),
            Some(b'n') => self.literal(b"null", B::null()),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(ParseError::Syntax),
        }
    }

    fn open_container(&mut self, level: usize) -> Result<(), ParseError> {
        if self.limits.depth_rule == DepthRule::Containers {
            let depth = level.checked_add(1).ok_or(ParseError::TooDeep)?;
            if depth > self.limits.max_depth {
                return Err(ParseError::TooDeep);
            }
        }
        self.containers = self.containers.saturating_add(1);
        if self.containers > self.limits.max_containers {
            return Err(ParseError::TooManyContainers);
        }
        self.next_byte();
        Ok(())
    }

    fn array(&mut self, level: usize) -> Result<B::Value, ParseError> {
        self.open_container(level)?;
        let inner = level.checked_add(1).ok_or(ParseError::TooDeep)?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.next_byte();
            return Ok(B::array(items));
        }
        loop {
            self.skip_whitespace();
            let item = self.value(inner)?;
            grow(&mut items, self.budget)?;
            items.push(item);
            self.skip_whitespace();
            match self.next_byte() {
                Some(b',') => {}
                Some(b']') => {
                    trim(&mut items, self.budget)?;
                    return Ok(B::array(items));
                }
                _ => return Err(ParseError::Syntax),
            }
        }
    }

    fn object(&mut self, level: usize) -> Result<B::Value, ParseError> {
        self.open_container(level)?;
        let inner = level.checked_add(1).ok_or(ParseError::TooDeep)?;
        let mut members = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.next_byte();
            return B::object(members, self.budget);
        }
        loop {
            self.skip_whitespace();
            if self.peek() != Some(b'"') {
                return Err(ParseError::Syntax);
            }
            let key = self.string(StringRole::Name)?;
            self.skip_whitespace();
            if self.next_byte() != Some(b':') {
                return Err(ParseError::Syntax);
            }
            self.skip_whitespace();
            let value = self.value(inner)?;
            grow(&mut members, self.budget)?;
            members.push((key, value));
            self.skip_whitespace();
            match self.next_byte() {
                Some(b',') => {}
                Some(b'}') => break,
                _ => return Err(ParseError::Syntax),
            }
        }
        B::object(members, self.budget)
    }

    fn string(&mut self, role: StringRole) -> Result<String, ParseError> {
        self.next_byte();
        let raw = self.raw_string_len();
        self.budget.charge(raw)?;
        let mut out = String::with_capacity(raw);
        loop {
            let run = self
                .rest()
                .iter()
                .position(|&byte| byte == b'"' || byte == b'\\' || byte < 0x20)
                .ok_or(ParseError::Syntax)?;
            let start = self.pos;
            self.pos = self.pos.saturating_add(run);
            out.push_str(self.text.get(start..self.pos).ok_or(ParseError::Syntax)?);
            match self.next_byte() {
                Some(b'"') => break,
                Some(b'\\') => self.escape(&mut out)?,
                _ => return Err(ParseError::Syntax),
            }
        }
        if !self.string_within_limit(&out, role) {
            return Err(ParseError::StringTooLong);
        }
        if out.len() < out.capacity() {
            self.budget.charge(out.len())?;
            out.shrink_to_fit();
            self.budget.release(raw);
        }
        Ok(out)
    }

    fn escape(&mut self, out: &mut String) -> Result<(), ParseError> {
        let character = match self.next_byte().ok_or(ParseError::Syntax)? {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{0008}',
            b'f' => '\u{000c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => self.unicode_escape()?,
            _ => return Err(ParseError::Syntax),
        };
        out.push(character);
        Ok(())
    }

    fn raw_string_len(&self) -> usize {
        let mut at = self.pos;
        let bytes = self.text.as_bytes();
        while let Some(&byte) = bytes.get(at) {
            match byte {
                b'"' => break,
                b'\\' => at = at.saturating_add(2),
                _ => at = at.saturating_add(1),
            }
        }
        at.min(bytes.len()).saturating_sub(self.pos)
    }

    fn string_within_limit(&self, text: &str, role: StringRole) -> bool {
        if role == StringRole::Value
            && text
                .get(..5)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
            && self
                .limits
                .max_data_string_bytes
                .is_some_and(|limit| text.len() <= limit)
        {
            return true;
        }
        text.len() <= self.limits.max_string_chars
            || text.chars().count() <= self.limits.max_string_chars
    }

    fn unicode_escape(&mut self) -> Result<char, ParseError> {
        let first = self.hex4()?;
        let scalar = match first {
            0xD800..=0xDBFF => {
                self.rest()
                    .strip_prefix(b"\\u")
                    .ok_or(ParseError::UnpairedSurrogate)?;
                self.pos = self.pos.saturating_add(2);
                let second = self.hex4()?;
                if !(0xDC00..=0xDFFF).contains(&second) {
                    return Err(ParseError::UnpairedSurrogate);
                }
                let high = u32::from(first & 0x03FF)
                    .checked_shl(10)
                    .ok_or(ParseError::UnpairedSurrogate)?;
                let low = u32::from(second & 0x03FF);
                high.checked_add(low)
                    .and_then(|offset| offset.checked_add(0x1_0000))
                    .ok_or(ParseError::UnpairedSurrogate)?
            }
            0xDC00..=0xDFFF => return Err(ParseError::UnpairedSurrogate),
            other => u32::from(other),
        };
        char::from_u32(scalar).ok_or(ParseError::UnpairedSurrogate)
    }

    fn hex4(&mut self) -> Result<u16, ParseError> {
        let digits = self.rest().get(..4).ok_or(ParseError::Syntax)?;
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err(ParseError::Syntax);
        }
        let digits = std::str::from_utf8(digits).map_err(|_| ParseError::Syntax)?;
        let value = u16::from_str_radix(digits, 16).map_err(|_| ParseError::Syntax)?;
        self.pos = self.pos.saturating_add(4);
        Ok(value)
    }

    fn digits(&mut self) -> usize {
        let count = self
            .rest()
            .iter()
            .position(|byte| !byte.is_ascii_digit())
            .unwrap_or(self.rest().len());
        self.pos = self.pos.saturating_add(count);
        count
    }

    fn number(&mut self) -> Result<B::Value, ParseError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.next_byte();
        }
        match self.next_byte() {
            Some(b'0') => {}
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(ParseError::Syntax),
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            self.next_byte();
            is_float = true;
            if self.digits() == 0 {
                return Err(ParseError::Syntax);
            }
        }
        if let Some(b'e' | b'E') = self.peek() {
            self.next_byte();
            is_float = true;
            if let Some(b'+' | b'-') = self.peek() {
                self.next_byte();
            }
            if self.digits() == 0 {
                return Err(ParseError::Syntax);
            }
        }
        let lexeme = self.text.get(start..self.pos).ok_or(ParseError::Syntax)?;
        B::number(
            lexeme,
            is_float,
            self.limits.numbers.unsafe_integers,
            self.budget,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StringRole {
    Name,
    Value,
}

fn grow<T>(items: &mut Vec<T>, budget: &mut Budget) -> Result<(), ParseError> {
    if items.len() < items.capacity() {
        return Ok(());
    }
    let old = items.capacity();
    let new = old.saturating_mul(2).max(4);
    budget.charge(new.saturating_mul(size_of::<T>()))?;
    items.reserve_exact(new.saturating_sub(items.len()));
    budget.release(old.saturating_mul(size_of::<T>()));
    Ok(())
}

fn trim<T>(items: &mut Vec<T>, budget: &mut Budget) -> Result<(), ParseError> {
    if items.len() == items.capacity() {
        return Ok(());
    }
    let old = items.capacity();
    budget.charge(items.len().saturating_mul(size_of::<T>()))?;
    items.shrink_to_fit();
    budget.release(old.saturating_mul(size_of::<T>()));
    Ok(())
}

fn has_duplicate_key<T>(members: &[(String, T)], budget: &mut Budget) -> Result<bool, ParseError> {
    // The logical charge keeps the same admission boundary for either scratch buffer.
    let charge = members.len().saturating_mul(size_of::<&str>());
    budget.charge(charge)?;
    let mut inline_keys = [""; 8];
    let mut heap_keys;
    let keys = if let Some(keys) = inline_keys.get_mut(..members.len()) {
        for (slot, (key, _)) in keys.iter_mut().zip(members) {
            *slot = key.as_str();
        }
        keys
    } else {
        heap_keys = members
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>();
        &mut heap_keys
    };
    keys.sort_unstable();
    let duplicate = keys
        .windows(2)
        .any(|pair| matches!(pair, [first, second] if first == second));
    budget.release(charge);
    Ok(duplicate)
}

/// Re-encodes a parsed value. Used for byte-identity checks of example frames
/// and round-trip properties; `UnsafeInt` cannot be re-encoded.
impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Number(Number::Int(value)) => serializer.serialize_i64(*value),
            Self::Number(Number::Float(value)) => serializer.serialize_f64(*value),
            Self::Number(Number::UnsafeInt) => Err(serde::ser::Error::custom(UnsafeIntegerLiteral)),
            Self::String(value) => serializer.serialize_str(value),
            Self::Array(items) => {
                let mut sequence = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    sequence.serialize_element(item)?;
                }
                sequence.end()
            }
            Self::Object(members) => {
                let mut map = serializer.serialize_map(Some(members.len()))?;
                for (key, value) in members {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

struct UnsafeIntegerLiteral;

impl fmt::Display for UnsafeIntegerLiteral {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("integer literal outside ±(2^53−1)")
    }
}

#[cfg(test)]
#[expect(
    clippy::arithmetic_side_effects,
    reason = "the memory measurement sums capacities of bounded fixtures"
)]
mod tests;
