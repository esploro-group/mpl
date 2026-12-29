//! regulog proof records.
//!
//! [regulog](https://github.com/esploro-group/regulog) stores evidence as a JSON
//! "proof record" that anyone can check with `regulog verify-record <file>`. This
//! module builds, writes and verifies records in that format, so the same verifier
//! covers mpl's view of the traffic.
//!
//! The rule (regulog `regulog_core/provenance.py`):
//!
//! - `canonical_json(obj)` is Python's
//!   `json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False)`;
//! - `record_sha256` is the SHA-256 hex digest of the UTF-8 canonical JSON of the
//!   record **without** its `record_sha256` field.
//!
//! Byte-for-byte compatibility with Python matters, so this module does not rely
//! on `serde_json`'s formatting. It has its own parser ([`parse_json`]) that reads
//! a document the way Python's `json.loads` does (integers stay exact, floats are
//! IEEE doubles, `NaN`/`Infinity` are accepted, the last duplicate key wins) and
//! its own writer ([`canonical_json`]) that writes it the way `json.dumps` does:
//!
//! - keys sorted by code point, no whitespace;
//! - non-ASCII text written as UTF-8, not `\u` escapes;
//! - `"` and `\` escaped, `\n \r \t \b \f` as short escapes, other control
//!   characters as lowercase `\u00XX`;
//! - floats written as Python's `repr(float)` writes them (`1e-07`, `1e+16`,
//!   `100.0`, `-0.0`), see [`python_float_repr`].
//!
//! The cross-language fixtures in `tests/fixtures/regulog/` were written by
//! regulog's own `write_proof`; `tests/regulog_compat.rs` checks them.
//!
//! The interaction records mpl itself writes ([`interaction_record`]) keep floats
//! out of the hashed body anyway: QoM scores are written as integer basis points.
//!
//! This is a record format alongside mpl's BLAKE3 semantic hash
//! ([`crate::hash`]); it does not replace it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Name of the content-hash field (regulog `RECORD_HASH_FIELD`).
pub const RECORD_HASH_FIELD: &str = "record_sha256";

/// `regulog_version` written into records (the regulog record format version).
pub const REGULOG_VERSION: &str = "0.3.0";

/// `inputs.kind` of the record mpl writes per tool call.
pub const INTERACTION_KIND: &str = "mpl.interaction";

/// Key under `rule_pack_digests` for the digest of the contract set in force.
pub const CONTRACTS_DIGEST_KEY: &str = "mpl.contracts";

/// Prefix of the proof ids mpl generates.
pub const PROOF_ID_PREFIX: &str = "MPL";

/// Python's `json.loads` refuses integers longer than this (`sys.int_info.default_max_str_digits`).
const MAX_INT_DIGITS: usize = 4300;

/// Nesting limit for [`parse_json`], well below Python's recursion limit.
const MAX_DEPTH: usize = 512;

/// The top-level fields of a regulog record, in the order regulog writes them.
const RECORD_FIELD_ORDER: [&str; 7] = [
    "proof_id",
    "regulog_version",
    "evaluated_at",
    "inputs",
    "verdict",
    "rule_pack_digests",
    RECORD_HASH_FIELD,
];

/// Errors from reading, building or writing proof records.
#[derive(Debug, thiserror::Error)]
pub enum ProofRecordError {
    /// The text is not JSON that Python's `json.loads` would accept.
    #[error("invalid JSON at byte {offset}: {message}")]
    Parse { offset: usize, message: String },
    /// A proof record must be a JSON object.
    #[error("a proof record must be a JSON object")]
    NotObject,
    /// The record has no usable `proof_id` for a file name.
    #[error("invalid proof_id for a file name: {0}")]
    InvalidProofId(String),
    /// A value cannot be written as JSON (for example a non-finite float in a `serde_json::Value`).
    #[error("value cannot be written as a proof record: {0}")]
    Unrepresentable(String),
    /// File system error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A JSON value with the semantics of Python's `json` module.
///
/// Integers are kept as their exact decimal text (Python ints are unbounded),
/// floats as `f64`, and objects keep their insertion order (canonical output sorts
/// them).
#[derive(Debug, Clone, PartialEq)]
pub enum CanonValue {
    Null,
    Bool(bool),
    /// Exact decimal integer, already normalised (`-0` is `0`).
    Int(String),
    Float(f64),
    Str(String),
    Array(Vec<CanonValue>),
    Object(Vec<(String, CanonValue)>),
}

impl CanonValue {
    /// Look up a key in an object.
    pub fn get(&self, key: &str) -> Option<&CanonValue> {
        match self {
            CanonValue::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The string, if this is a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            CanonValue::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Insert or replace a key in an object (replacing keeps the key's position,
    /// as a Python dict does). No-op on non-objects.
    pub fn insert(&mut self, key: &str, value: CanonValue) {
        if let CanonValue::Object(entries) = self {
            if let Some(slot) = entries.iter_mut().find(|(k, _)| k == key) {
                slot.1 = value;
            } else {
                entries.push((key.to_string(), value));
            }
        }
    }

    /// Convert from a `serde_json::Value`.
    pub fn from_json(value: &Value) -> Result<Self, ProofRecordError> {
        Ok(match value {
            Value::Null => CanonValue::Null,
            Value::Bool(b) => CanonValue::Bool(*b),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    CanonValue::Int(i.to_string())
                } else if let Some(u) = n.as_u64() {
                    CanonValue::Int(u.to_string())
                } else if let Some(f) = n.as_f64() {
                    CanonValue::Float(f)
                } else {
                    return Err(ProofRecordError::Unrepresentable(n.to_string()));
                }
            }
            Value::String(s) => CanonValue::Str(s.clone()),
            Value::Array(items) => CanonValue::Array(
                items
                    .iter()
                    .map(CanonValue::from_json)
                    .collect::<Result<_, _>>()?,
            ),
            Value::Object(map) => {
                let mut out = CanonValue::Object(Vec::with_capacity(map.len()));
                for (k, v) in map {
                    out.insert(k, CanonValue::from_json(v)?);
                }
                out
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Parsing (Python json.loads semantics)
// ---------------------------------------------------------------------------

/// Parse JSON text the way Python's `json.loads` does.
pub fn parse_json(text: &str) -> Result<CanonValue, ProofRecordError> {
    let mut p = Parser {
        s: text.as_bytes(),
        text,
        i: 0,
    };
    p.skip_ws();
    let value = p.value(0)?;
    p.skip_ws();
    if p.i != p.s.len() {
        return Err(p.err("extra data after the JSON value"));
    }
    Ok(value)
}

struct Parser<'a> {
    s: &'a [u8],
    text: &'a str,
    i: usize,
}

impl Parser<'_> {
    fn err(&self, message: &str) -> ProofRecordError {
        ProofRecordError::Parse {
            offset: self.i,
            message: message.to_string(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn eat_literal(&mut self, lit: &str) -> bool {
        if self.s[self.i..].starts_with(lit.as_bytes()) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<CanonValue, ProofRecordError> {
        if depth > MAX_DEPTH {
            return Err(self.err("nesting too deep"));
        }
        match self.peek() {
            None => Err(self.err("expecting value")),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(CanonValue::Str(self.string()?)),
            Some(b'n') if self.eat_literal("null") => Ok(CanonValue::Null),
            Some(b't') if self.eat_literal("true") => Ok(CanonValue::Bool(true)),
            Some(b'f') if self.eat_literal("false") => Ok(CanonValue::Bool(false)),
            Some(b'N') if self.eat_literal("NaN") => Ok(CanonValue::Float(f64::NAN)),
            Some(b'I') if self.eat_literal("Infinity") => Ok(CanonValue::Float(f64::INFINITY)),
            Some(b'-') if self.eat_literal("-Infinity") => Ok(CanonValue::Float(f64::NEG_INFINITY)),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.err("expecting value")),
        }
    }

    fn object(&mut self, depth: usize) -> Result<CanonValue, ProofRecordError> {
        self.i += 1; // '{'
        let mut obj = CanonValue::Object(Vec::new());
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(obj);
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.err("expecting property name enclosed in double quotes"));
            }
            let key = self.string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.err("expecting ':' delimiter"));
            }
            self.i += 1;
            self.skip_ws();
            let value = self.value(depth + 1)?;
            obj.insert(&key, value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(obj);
                }
                _ => return Err(self.err("expecting ',' delimiter")),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<CanonValue, ProofRecordError> {
        self.i += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(CanonValue::Array(items));
        }
        loop {
            self.skip_ws();
            items.push(self.value(depth + 1)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(CanonValue::Array(items));
                }
                _ => return Err(self.err("expecting ',' delimiter")),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, ProofRecordError> {
        let digits = self
            .text
            .get(self.i..self.i + 4)
            .filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| self.err("invalid \\uXXXX escape"))?;
        let value =
            u32::from_str_radix(digits, 16).map_err(|_| self.err("invalid \\uXXXX escape"))?;
        self.i += 4;
        Ok(value)
    }

    fn string(&mut self) -> Result<String, ProofRecordError> {
        self.i += 1; // opening quote
        let mut out = String::new();
        loop {
            let start = self.i;
            while let Some(b) = self.peek() {
                if b == b'"' || b == b'\\' || b < 0x20 {
                    break;
                }
                self.i += 1;
            }
            // `start..i` only ever splits at ASCII bytes, so it is a char boundary.
            out.push_str(&self.text[start..self.i]);
            match self.peek() {
                None => return Err(self.err("unterminated string")),
                Some(b'"') => {
                    self.i += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.i += 1;
                    let esc = self.peek().ok_or_else(|| self.err("unterminated string"))?;
                    self.i += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let mut cp = self.hex4()?;
                            if (0xd800..=0xdbff).contains(&cp)
                                && self.s[self.i..].starts_with(b"\\u")
                            {
                                let save = self.i;
                                self.i += 2;
                                let low = self.hex4()?;
                                if (0xdc00..=0xdfff).contains(&low) {
                                    cp = 0x10000 + ((cp - 0xd800) << 10) + (low - 0xdc00);
                                } else {
                                    self.i = save;
                                }
                            }
                            // Python keeps a lone surrogate, but then cannot encode it as
                            // UTF-8 to hash it, so such a record cannot be checked either way.
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| self.err("lone surrogate in \\u escape"))?;
                            out.push(ch);
                        }
                        _ => {
                            self.i -= 1;
                            return Err(self.err("invalid \\escape"));
                        }
                    }
                }
                Some(_) => return Err(self.err("invalid control character in string")),
            }
        }
    }

    fn number(&mut self) -> Result<CanonValue, ProofRecordError> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            }
            _ => {
                self.i = start;
                return Err(self.err("expecting value"));
            }
        }
        let int_end = self.i;
        let mut is_float = false;
        if self.peek() == Some(b'.') && matches!(self.s.get(self.i + 1), Some(b'0'..=b'9')) {
            is_float = true;
            self.i += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let save = self.i;
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if matches!(self.peek(), Some(b'0'..=b'9')) {
                is_float = true;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            } else {
                // Python's number pattern does not match a bare exponent marker;
                // the leftover text then fails as extra data.
                self.i = save;
            }
        }
        let token = &self.text[start..self.i];
        if is_float {
            let f: f64 = token.parse().map_err(|_| self.err("invalid number"))?;
            return Ok(CanonValue::Float(f));
        }
        let digits = &self.text[start..int_end];
        let unsigned = digits.trim_start_matches('-');
        if unsigned.len() > MAX_INT_DIGITS {
            return Err(self.err("integer has too many digits"));
        }
        Ok(CanonValue::Int(if unsigned == "0" {
            "0".to_string()
        } else {
            digits.to_string()
        }))
    }
}

// ---------------------------------------------------------------------------
// Canonical JSON (Python json.dumps semantics)
// ---------------------------------------------------------------------------

/// Write `x` the way Python's `repr(float)` (and so `json.dumps`) writes it.
///
/// Python uses the shortest digit string that round-trips, then picks fixed
/// notation when the decimal exponent is in `-4 <= exp < 16` and scientific
/// notation (`1e-07`, `1.5e+16`) otherwise. Rust's `{:e}` gives the same shortest
/// digits, so only the layout differs.
pub fn python_float_repr(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    let sci = format!("{:e}", x.abs());
    let (mantissa, exp) = sci
        .split_once('e')
        .expect("LowerExp always has an exponent");
    let exp: i32 = exp.parse().expect("LowerExp exponent is an integer");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    // Python's `decpt`: value = 0.DIGITS * 10^decpt.
    let decpt = exp + 1;
    let mut out = String::from(sign);
    if !(-4 < decpt && decpt <= 16) {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let e = decpt - 1;
        let _ = write!(out, "e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    } else if decpt <= 0 {
        out.push_str("0.");
        out.push_str(&"0".repeat((-decpt) as usize));
        out.push_str(&digits);
    } else {
        let d = decpt as usize;
        if d >= digits.len() {
            out.push_str(&digits);
            out.push_str(&"0".repeat(d - digits.len()));
            out.push_str(".0");
        } else {
            out.push_str(&digits[..d]);
            out.push('.');
            out.push_str(&digits[d..]);
        }
    }
    out
}

fn write_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_canonical(out: &mut String, value: &CanonValue) {
    match value {
        CanonValue::Null => out.push_str("null"),
        CanonValue::Bool(true) => out.push_str("true"),
        CanonValue::Bool(false) => out.push_str("false"),
        CanonValue::Int(digits) => out.push_str(digits),
        CanonValue::Float(f) => out.push_str(&python_float_repr(*f)),
        CanonValue::Str(s) => write_json_string(out, s),
        CanonValue::Array(items) => {
            out.push('[');
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                write_canonical(out, item);
            }
            out.push(']');
        }
        CanonValue::Object(entries) => {
            // Rust orders `str` by UTF-8 bytes, which is code point order, the
            // order Python's `sort_keys` uses.
            let mut sorted: Vec<&(String, CanonValue)> = entries.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            out.push('{');
            for (n, (k, v)) in sorted.into_iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                write_json_string(out, k);
                out.push(':');
                write_canonical(out, v);
            }
            out.push('}');
        }
    }
}

/// regulog `canonical_json`: sorted keys, no whitespace, not ASCII-escaped.
pub fn canonical_json(value: &CanonValue) -> String {
    let mut out = String::new();
    write_canonical(&mut out, value);
    out
}

/// [`canonical_json`] of a `serde_json::Value`.
pub fn canonical_json_value(value: &Value) -> Result<String, ProofRecordError> {
    Ok(canonical_json(&CanonValue::from_json(value)?))
}

/// SHA-256 hex digest of the UTF-8 canonical JSON of `value`.
pub fn canonical_sha256(value: &CanonValue) -> String {
    sha256_hex(canonical_json(value).as_bytes())
}

/// SHA-256 hex digest of the canonical JSON of tool arguments: the
/// `arguments_sha256` written in interaction records and in regulus audit
/// events, so the two always agree. Anyone holding the arguments can recompute
/// it with regulog's `canonical_json`.
pub fn arguments_sha256(arguments: &Value) -> String {
    match CanonValue::from_json(arguments) {
        Ok(v) => canonical_sha256(&v),
        // A serde_json::Value always converts; keep a defined value regardless.
        Err(_) => sha256_hex(arguments.to_string().as_bytes()),
    }
}

/// SHA-256 hex digest of some bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{:02x}", b);
    }
    out
}

/// regulog `record_sha256`: the canonical hash of `record` without its
/// `record_sha256` field.
pub fn record_sha256(record: &CanonValue) -> Result<String, ProofRecordError> {
    match record {
        CanonValue::Object(entries) => {
            let body = CanonValue::Object(
                entries
                    .iter()
                    .filter(|(k, _)| k != RECORD_HASH_FIELD)
                    .cloned()
                    .collect(),
            );
            Ok(canonical_sha256(&body))
        }
        _ => Err(ProofRecordError::NotObject),
    }
}

// ---------------------------------------------------------------------------
// Verification
// ---------------------------------------------------------------------------

/// The three outcomes of `regulog verify-record`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordStatus {
    /// The record matches its `record_sha256`.
    Valid,
    /// The record was changed after it was written, or its hash field is malformed.
    Tampered,
    /// The record has no `record_sha256`: it cannot be checked for edits.
    NoHash,
}

impl RecordStatus {
    /// The status word regulog prints (`valid`, `tampered`, `no_hash`).
    pub fn as_str(self) -> &'static str {
        match self {
            RecordStatus::Valid => "valid",
            RecordStatus::Tampered => "tampered",
            RecordStatus::NoHash => "no_hash",
        }
    }

    /// regulog's `intact` value: `true`, `false`, or `None` for no hash.
    pub fn intact(self) -> Option<bool> {
        match self {
            RecordStatus::Valid => Some(true),
            RecordStatus::Tampered => Some(false),
            RecordStatus::NoHash => None,
        }
    }
}

/// Result of checking one record.
#[derive(Debug, Clone)]
pub struct RecordCheck {
    pub status: RecordStatus,
    /// The record's `proof_id`, whatever JSON value it is.
    pub proof_id: Option<CanonValue>,
    /// The stored `record_sha256`, whatever JSON value it is.
    pub stored_record_sha256: Option<CanonValue>,
    /// The hash computed over the record now.
    pub computed_record_sha256: String,
}

/// regulog `verify_record`, on a parsed record.
pub fn verify_record(record: &CanonValue) -> Result<RecordCheck, ProofRecordError> {
    let computed = record_sha256(record)?;
    let stored = record.get(RECORD_HASH_FIELD).cloned();
    let status = match &stored {
        None => RecordStatus::NoHash,
        Some(CanonValue::Str(claimed)) if *claimed == computed => RecordStatus::Valid,
        Some(_) => RecordStatus::Tampered,
    };
    Ok(RecordCheck {
        status,
        proof_id: record.get("proof_id").cloned(),
        stored_record_sha256: stored,
        computed_record_sha256: computed,
    })
}

/// Parse and verify a record from its file text.
pub fn verify_record_text(text: &str) -> Result<RecordCheck, ProofRecordError> {
    verify_record(&parse_json(text)?)
}

/// Read and verify a record file.
pub fn verify_record_file(path: impl AsRef<Path>) -> Result<RecordCheck, ProofRecordError> {
    verify_record_text(&std::fs::read_to_string(path)?)
}

// ---------------------------------------------------------------------------
// Building and writing
// ---------------------------------------------------------------------------

/// A new proof id, `<prefix>-<UTC YYYYmmdd-HHMMSS>-<8 hex>`, as regulog's `new_proof_id`.
pub fn new_proof_id(prefix: &str) -> String {
    let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    format!("{}-{}-{}", prefix, ts, &suffix[..8])
}

/// The current time in the form Python's `datetime.now(timezone.utc).isoformat()` writes.
pub fn evaluated_at_now() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.6f+00:00")
        .to_string()
}

/// Build a record (without `record_sha256`), as regulog's `make_proof_record`.
pub fn make_proof_record(
    proof_id: &str,
    evaluated_at: &str,
    inputs: &Value,
    verdict: &Value,
    rule_pack_digests: &[(String, String)],
) -> Result<CanonValue, ProofRecordError> {
    let digests = CanonValue::Object(
        rule_pack_digests
            .iter()
            .map(|(k, v)| (k.clone(), CanonValue::Str(v.clone())))
            .collect(),
    );
    Ok(CanonValue::Object(vec![
        ("proof_id".into(), CanonValue::Str(proof_id.into())),
        (
            "regulog_version".into(),
            CanonValue::Str(REGULOG_VERSION.into()),
        ),
        ("evaluated_at".into(), CanonValue::Str(evaluated_at.into())),
        ("inputs".into(), CanonValue::from_json(inputs)?),
        ("verdict".into(), CanonValue::from_json(verdict)?),
        ("rule_pack_digests".into(), digests),
    ]))
}

/// Set `record_sha256` on `record` (replacing any old value) and return it.
pub fn seal_record(record: &mut CanonValue) -> Result<String, ProofRecordError> {
    let hash = record_sha256(record)?;
    record.insert(RECORD_HASH_FIELD, CanonValue::Str(hash.clone()));
    Ok(hash)
}

fn write_pretty(out: &mut String, value: &CanonValue, indent: usize, top: bool) {
    let pad = |out: &mut String, n: usize| out.extend(std::iter::repeat(' ').take(n));
    match value {
        CanonValue::Array(items) if !items.is_empty() => {
            out.push_str("[\n");
            for (n, item) in items.iter().enumerate() {
                pad(out, indent + 2);
                write_pretty(out, item, indent + 2, false);
                out.push_str(if n + 1 < items.len() { ",\n" } else { "\n" });
            }
            pad(out, indent);
            out.push(']');
        }
        CanonValue::Object(entries) if !entries.is_empty() => {
            let mut ordered: Vec<&(String, CanonValue)> = entries.iter().collect();
            if top {
                // regulog's field order first, anything else after, sorted.
                let rank = |k: &str| {
                    RECORD_FIELD_ORDER
                        .iter()
                        .position(|f| *f == k)
                        .unwrap_or(RECORD_FIELD_ORDER.len())
                };
                ordered.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then(a.0.cmp(&b.0)));
            } else {
                ordered.sort_by(|a, b| a.0.cmp(&b.0));
            }
            out.push_str("{\n");
            for (n, (k, v)) in ordered.iter().enumerate() {
                pad(out, indent + 2);
                write_json_string(out, k);
                out.push_str(": ");
                write_pretty(out, v, indent + 2, false);
                out.push_str(if n + 1 < ordered.len() { ",\n" } else { "\n" });
            }
            pad(out, indent);
            out.push('}');
        }
        other => write_canonical(out, other),
    }
}

/// The file text [`write_proof`] writes: indented JSON, UTF-8, regulog's field
/// order at the top level and sorted keys below it. Whitespace and key order do
/// not affect `record_sha256`.
pub fn record_file_text(record: &CanonValue) -> String {
    let mut out = String::new();
    write_pretty(&mut out, record, 0, true);
    out
}

/// regulog `write_proof`: seal `record` and write it as `<proof_id>.json` in
/// `directory` (created if missing). Returns the file path.
pub fn write_proof(
    record: &mut CanonValue,
    directory: impl AsRef<Path>,
) -> Result<PathBuf, ProofRecordError> {
    let proof_id = record
        .get("proof_id")
        .and_then(CanonValue::as_str)
        .unwrap_or("")
        .to_string();
    if proof_id.is_empty() || proof_id.starts_with('.') || proof_id.contains(['/', '\\', '\0']) {
        return Err(ProofRecordError::InvalidProofId(proof_id));
    }
    seal_record(record)?;
    let directory = directory.as_ref();
    std::fs::create_dir_all(directory)?;
    let path = directory.join(format!("{proof_id}.json"));
    let tmp = directory.join(format!(".{proof_id}.json.tmp"));
    std::fs::write(&tmp, record_file_text(record))?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// mpl.interaction records
// ---------------------------------------------------------------------------

/// What was called, for `inputs` of an `mpl.interaction` record.
#[derive(Debug, Clone, Default)]
pub struct InteractionInputs {
    /// Protocol, for example `mcp`.
    pub protocol: String,
    /// JSON-RPC method, for example `tools/call`.
    pub method: String,
    /// Tool name.
    pub tool: String,
    /// Upstream server the call went to.
    pub server: String,
    /// Who made the call, if known.
    pub actor: Option<String>,
    /// JSON-RPC request id.
    pub request_id: Option<Value>,
    /// The tool arguments. Only their hashes are written, never the arguments themselves.
    pub arguments: Value,
    /// Redacted arguments, once a redaction step (regulus) provides them.
    pub redacted_arguments: Option<Value>,
}

/// The contract (schema/QoM) result, for `verdict.contract`.
#[derive(Debug, Clone, Default)]
pub struct ContractResult {
    /// Whether the call carried an SType and was validated.
    pub checked: bool,
    pub stype: Option<String>,
    pub valid: bool,
    pub schema_valid: bool,
    pub qom_passed: bool,
    pub profile: Option<String>,
    pub errors: Vec<String>,
}

/// What happened, for `verdict` of an `mpl.interaction` record.
#[derive(Debug, Clone, Default)]
pub struct InteractionVerdict {
    pub contract: ContractResult,
    /// QoM scores in `[0, 1]`, by metric name; written as integer basis points.
    pub qom_scores: Vec<(String, f64)>,
    /// Whether the call was forwarded upstream (false when mpl blocked it).
    pub forwarded: bool,
    /// HTTP status of the upstream response.
    pub upstream_status: Option<u16>,
    /// SHA-256 of the canonical JSON of the upstream response (or of its bytes if not JSON).
    pub response_sha256: Option<String>,
    /// closegate decision, once that integration provides one.
    pub closegate: Option<Value>,
    /// regulus decision, once that integration provides one.
    pub regulus: Option<Value>,
}

/// A score in `[0, 1]` as integer basis points (`0.95` -> `9500`), so no float
/// enters the hashed body.
pub fn score_basis_points(score: f64) -> Option<i64> {
    if score.is_finite() {
        Some((score.clamp(0.0, 1.0) * 10_000.0).round() as i64)
    } else {
        None
    }
}

/// Build an `mpl.interaction` record (unsealed; [`write_proof`] seals it).
///
/// `contracts_digest` goes under `rule_pack_digests["mpl.contracts"]`.
pub fn interaction_record(
    proof_id: &str,
    evaluated_at: &str,
    inputs: &InteractionInputs,
    verdict: &InteractionVerdict,
    contracts_digest: &str,
) -> Result<CanonValue, ProofRecordError> {
    let arguments_sha256 = arguments_sha256(&inputs.arguments);
    let arguments_semantic_hash = crate::hash::semantic_hash(&inputs.arguments).ok();
    let inputs_json = serde_json::json!({
        "kind": INTERACTION_KIND,
        "mpl_version": crate::MPL_VERSION,
        "protocol": inputs.protocol,
        "method": inputs.method,
        "tool": inputs.tool,
        "server": inputs.server,
        "actor": inputs.actor,
        "request_id": inputs.request_id,
        "arguments_sha256": arguments_sha256,
        "arguments_semantic_hash": arguments_semantic_hash,
        "redacted_arguments": inputs.redacted_arguments,
    });
    let scores: serde_json::Map<String, Value> = verdict
        .qom_scores
        .iter()
        .filter_map(|(k, v)| score_basis_points(*v).map(|bp| (k.clone(), Value::from(bp))))
        .collect();
    let c = &verdict.contract;
    let verdict_json = serde_json::json!({
        "contract": {
            "checked": c.checked,
            "stype": c.stype,
            "valid": c.valid,
            "schema_valid": c.schema_valid,
            "qom_passed": c.qom_passed,
            "profile": c.profile,
            "errors": c.errors,
        },
        "qom_scores_bp": scores,
        "forwarded": verdict.forwarded,
        "upstream_status": verdict.upstream_status,
        "response_sha256": verdict.response_sha256,
        "closegate": verdict.closegate,
        "regulus": verdict.regulus,
    });
    make_proof_record(
        proof_id,
        evaluated_at,
        &inputs_json,
        &verdict_json,
        &[(
            CONTRACTS_DIGEST_KEY.to_string(),
            contracts_digest.to_string(),
        )],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn float_repr_matches_python_layout() {
        let cases = [
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (100.0, "100.0"),
            (0.1, "0.1"),
            (1e-7, "1e-07"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (1.5e-5, "1.5e-05"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.2345e16, "1.2345e+16"),
            (123.456, "123.456"),
            (1e100, "1e+100"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (0.30000000000000004, "0.30000000000000004"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
            (f64::NAN, "NaN"),
        ];
        for (x, want) in cases {
            assert_eq!(python_float_repr(x), want, "{x:?}");
        }
    }

    #[test]
    fn canonical_json_matches_python_rules() {
        let v = parse_json(
            r#"{"b": [1, 2.50, -0, 1E2, {}], "a": "é\"\\\n\u0001\u007f\u2028/", "B": null, "10": true, "9": false}"#,
        )
        .unwrap();
        assert_eq!(
            canonical_json(&v),
            "{\"10\":true,\"9\":false,\"B\":null,\"a\":\"é\\\"\\\\\\n\\u0001\u{7f}\u{2028}/\",\"b\":[1,2.5,0,100.0,{}]}"
        );
    }

    #[test]
    fn parser_follows_python() {
        // Last duplicate key wins.
        assert_eq!(
            canonical_json(&parse_json(r#"{"a":1,"a":2}"#).unwrap()),
            r#"{"a":2}"#
        );
        // Big integers stay exact.
        let big = "123456789012345678901234567890";
        assert_eq!(canonical_json(&parse_json(big).unwrap()), big);
        // Surrogate pairs combine.
        assert_eq!(
            parse_json(r#""\ud83d\ude00""#).unwrap(),
            CanonValue::Str("😀".into())
        );
        // NaN and Infinity are accepted, as Python does.
        assert_eq!(
            canonical_json(&parse_json("[NaN,-Infinity]").unwrap()),
            "[NaN,-Infinity]"
        );
        for bad in [
            "",
            "01",
            "1.",
            "[1,]",
            "{\"a\" 1}",
            "\"\u{1}\"",
            "\"\\ud800\"",
            "nul",
            "1e",
            "\u{feff}{}",
        ] {
            assert!(parse_json(bad).is_err(), "{bad:?} should not parse");
        }
    }

    #[test]
    fn write_and_verify_round_trip() {
        let dir = std::env::temp_dir().join(format!("mpl-proof-{}", uuid::Uuid::new_v4()));
        let mut rec = make_proof_record(
            "MPL-test-1",
            "2026-12-29T00:00:00.000000+00:00",
            &json!({"x": 0.1, "s": "ü"}),
            &json!({"ok": true}),
            &[("p".into(), "d".into())],
        )
        .unwrap();
        let path = write_proof(&mut rec, &dir).unwrap();
        let check = verify_record_file(&path).unwrap();
        assert_eq!(check.status, RecordStatus::Valid);

        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\"ü\"", "\"u\"");
        assert_eq!(
            verify_record_text(&text).unwrap().status,
            RecordStatus::Tampered
        );

        let mut no_hash = parse_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
        if let CanonValue::Object(e) = &mut no_hash {
            e.retain(|(k, _)| k != RECORD_HASH_FIELD);
        }
        assert_eq!(
            verify_record(&no_hash).unwrap().status,
            RecordStatus::NoHash
        );

        let mut bad_type = parse_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
        bad_type.insert(RECORD_HASH_FIELD, CanonValue::Int("1".into()));
        assert_eq!(
            verify_record(&bad_type).unwrap().status,
            RecordStatus::Tampered
        );

        assert!(matches!(
            verify_record_text("[]"),
            Err(ProofRecordError::NotObject)
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn write_proof_rejects_path_like_ids() {
        for id in ["", "../x", "a/b", ".hidden"] {
            let mut rec = make_proof_record(id, "t", &json!({}), &json!({}), &[]).unwrap();
            assert!(
                write_proof(&mut rec, std::env::temp_dir()).is_err(),
                "{id:?}"
            );
        }
    }

    #[test]
    fn interaction_record_keeps_floats_out() {
        let rec = interaction_record(
            "MPL-x",
            "t",
            &InteractionInputs {
                protocol: "mcp".into(),
                method: "tools/call".into(),
                tool: "get_quote".into(),
                server: "localhost:8080".into(),
                arguments: json!({"amount": 1.5e-7}),
                ..Default::default()
            },
            &InteractionVerdict {
                qom_scores: vec![
                    ("sf".into(), 1.0),
                    ("ic".into(), 0.95),
                    ("oa".into(), f64::NAN),
                ],
                forwarded: true,
                ..Default::default()
            },
            "abc",
        )
        .unwrap();
        let text = canonical_json(&rec);
        assert!(
            text.contains(r#""qom_scores_bp":{"ic":9500,"sf":10000}"#),
            "{text}"
        );
        assert!(
            !text.contains("1.5e"),
            "arguments must only appear hashed: {text}"
        );
        assert_eq!(
            rec.get("rule_pack_digests")
                .unwrap()
                .get(CONTRACTS_DIGEST_KEY),
            Some(&CanonValue::Str("abc".into()))
        );
    }
}
