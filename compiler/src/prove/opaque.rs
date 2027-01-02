//! Runtime functions whose results the solver cannot compute. Equal arguments give equal results, and
//! a few facts about the results are known, such as the length of a hash.

use super::{BYTE_SEQUENCE, Kind, Prover, Step, Term, binary_word};
use crate::types::Type;
use osso_runtime::binary::FORMATS;

/// The limits that programs ask about, as in `n.bit_length() <= 64`.
const BIT_LENGTHS: [u32; 9] = [1, 7, 8, 16, 32, 63, 64, 128, 256];

/// The names of words in the order of `FORMATS`.
const WORDS: [&str; FORMATS.len()] =
    ["word_u8", "word_i8", "word_u16", "word_i16", "word_u32", "word_i32", "word_u64", "word_i64"];

impl Prover<'_> {
    pub(super) fn hash(&mut self, name: &'static str, data: &str, ty: &Type) -> Step<Term> {
        let hash = self.opaque(name, &[(data, BYTE_SEQUENCE)], ty)?;
        let size = if name == "sha256" { 32 } else { 64 };
        self.tell(&format!("(assert (= (seq.len {hash}) {size}))"))?;
        Ok(hash)
    }

    pub(super) fn bytes_to_hex(&mut self, data: &str, ty: &Type) -> Step<Term> {
        let text = self.opaque("hex", &[(data, BYTE_SEQUENCE)], ty)?;
        let bytes = self.byte_len(&text)?;
        self.tell(&format!("(assert (= {bytes} (str.len {text}) (* 2 (seq.len {data}))))"))?;
        Ok(text)
    }

    pub(super) fn bit_length(&mut self, number: &str, ty: &Type) -> Step<Term> {
        let length = self.opaque("bit_length", &[(number, "Int")], ty)?;
        self.tell(&format!("(assert (and (<= 0 {length} (abs {number}))))"))?;
        self.tell(&format!("(assert (= (= {length} 0) (= {number} 0)))"))?;
        for bits in BIT_LENGTHS {
            let limit = format!("(^ 2 {bits})");
            self.tell(&format!("(assert (= (<= {length} {bits}) (< (abs {number}) {limit})))"))?;
        }
        Ok(length)
    }

    /// The int of a known format at a byte offset.
    pub(super) fn word_at(
        &mut self,
        data: &str,
        at: &str,
        (size, signed): (usize, bool),
        big: &str,
    ) -> Step<Term> {
        let meaning = binary_word(data, at, size, signed, big);
        if self.in_closure {
            return Ok(meaning);
        }
        let word = format!("({} {data} {at} {big})", self.word_function(size, signed)?);
        self.tell(&format!("(assert (= {word} {meaning}))"))?;
        Ok(word)
    }

    /// With a name for a word, Z3 sees that two reads of one place are equal. To compare the words
    /// bit by bit takes it more than 10 seconds.
    fn word_function(&mut self, size: usize, signed: bool) -> Step<&'static str> {
        let index = FORMATS.iter().position(|format| *format == (size, signed));
        let name = WORDS[index.expect("a known format")];
        if self.opaque_functions.insert(name) {
            self.tell(&format!("(declare-fun {name} ({BYTE_SEQUENCE} Int Bool) Int)"))?;
        }
        Ok(name)
    }

    /// Without a known format, only the number of items is known.
    pub(super) fn unpack(
        &mut self,
        [data, format, order]: [&str; 3],
        [format_type, order_type]: [&Type; 2],
        ty: &Type,
    ) -> Step<Term> {
        let sorts = [self.sort(format_type)?, self.sort(order_type)?];
        let args = [(data, BYTE_SEQUENCE), (format, &*sorts[0]), (order, &*sorts[1])];
        let list = self.opaque("unpack", &args, ty)?;
        let (count, size) = (self.length(&list), self.format_size(format, format_type)?);
        self.tell(&format!("(assert (= {count} (div (seq.len {data}) {size})))"))?;
        if let Some((size, signed)) = self.known_format(format, format_type)? {
            let big = self.is_variant(order_type, 1, order)?;
            let name = self.word_function(size, signed)?;
            let words = self.for_items(&list, |index, item| {
                let at = format!("(* {size} {index})");
                let word = format!("({name} {data} {at} {big})");
                let meaning = binary_word(data, &at, size, signed, &big);
                let range = in_format(item, size, signed);
                format!("(and (= {item} {word}) (= {word} {meaning}) {range})")
            });
            self.tell(&format!("(assert {words})"))?;
        }
        Ok(list)
    }

    /// The bytes have a known number only. The error names a value that does not fit.
    pub(super) fn pack(
        &mut self,
        [values, format, order]: [&str; 3],
        [list_type, format_type, order_type]: [&Type; 3],
        ty: &Type,
    ) -> Step<Term> {
        let Type::Fallible { value: packed, errors } = ty else { unreachable!("it can fail") };
        let types = [list_type, format_type, order_type];
        let sorts = types.map(|ty| self.sort(ty));
        let [list_sort, format_sort, order_sort] = sorts;
        let (list_sort, format_sort, order_sort) = (list_sort?, format_sort?, order_sort?);
        let args = [(values, &*list_sort), (format, &*format_sort), (order, &*order_sort)];
        let data = self.opaque("pack", &args, packed)?;
        let Kind::List(number) = self.kind(list_type)? else { unreachable!("it packs a list") };
        let wrong = self.opaque("wrong_index", &args, &number)?;
        let count = self.length(values);
        let size = self.format_size(format, format_type)?;
        let fits = |prover: &mut Self, item: &str| prover.fits_format(item, format, format_type);
        let item = self.item(values, &wrong);
        let wrong_fits = fits(self, &item)?;
        // `wrong` is -1 when every item fits.
        let each = fits(self, "one")?;
        let each = self.for_items(values, |_, item| format!("(let ((one {item})) {each})"));
        self.tell(&format!(
            "(assert (=> (= {wrong} (- 1)) (= (seq.len {data}) (* {size} {count}))))"
        ))?;
        self.tell(&format!("(assert (=> (= {wrong} (- 1)) {each}))"))?;
        self.tell(&format!(
            "(assert (or (= {wrong} (- 1)) (and (<= 0 {wrong}) (< {wrong} {count}) (not {wrong_fits}))))"
        ))?;
        let error = self.data(&errors[0], 0, &[item, format.into()])?;
        let (done, failed) = (self.data(ty, 0, &[data])?, self.data(ty, 1, &[error])?);
        Ok(format!("(ite (= {wrong} (- 1)) {done} {failed})"))
    }

    fn fits_format(&mut self, item: &str, format: &str, ty: &Type) -> Step<Term> {
        self.by_format(format, ty, |size, signed| in_format(item, size, signed))
    }

    fn format_size(&mut self, format: &str, ty: &Type) -> Step<Term> {
        self.by_format(format, ty, |size, _| size.to_string())
    }

    fn by_format(
        &mut self,
        format: &str,
        ty: &Type,
        term: impl Fn(usize, bool) -> Term,
    ) -> Step<Term> {
        if let Some((size, signed)) = self.known_format(format, ty)? {
            return Ok(term(size, signed));
        }
        let (last_size, last_signed) = FORMATS[FORMATS.len() - 1];
        let mut result = term(last_size, last_signed);
        for (index, (size, signed)) in FORMATS.into_iter().enumerate() {
            let is_format = self.is_variant(ty, index, format)?;
            result = format!("(ite {is_format} {} {result})", term(size, signed));
        }
        Ok(result)
    }

    fn known_format(&mut self, format: &str, ty: &Type) -> Step<Option<(usize, bool)>> {
        for (index, known) in FORMATS.into_iter().enumerate() {
            if self.data(ty, index, &[])? == format {
                return Ok(Some(known));
            }
        }
        Ok(None)
    }

    /// The result of a function of which the solver knows only that equal arguments, each with its
    /// sort, give equal results.
    fn opaque(&mut self, name: &'static str, args: &[(&str, &str)], ty: &Type) -> Step<Term> {
        // The facts would name the item of a closure.
        self.symbol_allowed()?;
        if self.opaque_functions.insert(name) {
            let sorts: Vec<_> = args.iter().map(|(_, sort)| *sort).collect();
            let result = self.sort(ty)?;
            self.tell(&format!("(declare-fun known_{name} ({}) {result})", sorts.join(" ")))?;
        }
        let args: Vec<_> = args.iter().map(|(value, _)| *value).collect();
        self.define(format!("(known_{name} {})", args.join(" ")), ty)
    }
}

fn in_format(item: &str, size: usize, signed: bool) -> Term {
    let bits = 8 * size - usize::from(signed);
    let limit = 1u128 << bits;
    let first = if signed { format!("(- {limit})") } else { "0".into() };
    format!("(and (<= {first} {item}) (< {item} {limit}))")
}
