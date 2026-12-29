//! `std::deflate`.

use crate::native::{Args, Native, byte_position, count_of, native, pair};
use crate::operations::type_named;
use crate::system::from_bytes;
use crate::value::Value;
use flate2::Compression;
use flate2::bufread::{
    DeflateDecoder, DeflateEncoder, GzDecoder, GzEncoder, MultiGzDecoder, ZlibDecoder, ZlibEncoder,
};
use std::io::{self, ErrorKind, Read};

/// The variants of `Format` in their order.
#[derive(Clone, Copy)]
enum Format {
    Raw,
    Zlib,
    Gzip,
}

fn format_of(value: &Value) -> Format {
    let variant = value.as_tag().expect("the enum has no data").1;
    [Format::Raw, Format::Zlib, Format::Gzip][variant as usize]
}

fn compress(data: &[u8], format: Format) -> Vec<u8> {
    let (level, mut out) = (Compression::default(), Vec::new());
    match format {
        Format::Raw => DeflateEncoder::new(data, level).read_to_end(&mut out),
        Format::Zlib => ZlibEncoder::new(data, level).read_to_end(&mut out),
        Format::Gzip => GzEncoder::new(data, level).read_to_end(&mut out),
    }
    .expect("reading from memory does not fail");
    out
}

/// Reads up to `limit` bytes and one more, which shows that there are too many.
fn read(source: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    source.take((limit as u64).saturating_add(1)).read_to_end(&mut out)?;
    Ok(out)
}

fn decompress(args: Args, start: Option<Value>) -> Result<Value, String> {
    let input = args.value(0);
    let format = format_of(&args.value(1));
    let limit = count_of(&args.value(2));
    let bytes = input.as_bytes();
    let at = start.as_ref().map_or(0, |value| byte_position(value, bytes.len()));
    let mut data = &bytes[at..];
    let out = match format {
        Format::Raw => read(&mut DeflateDecoder::new(&mut data), limit),
        Format::Zlib => read(&mut ZlibDecoder::new(&mut data), limit),
        Format::Gzip if start.is_some() => read(&mut GzDecoder::new(&mut data), limit),
        Format::Gzip => read(&mut MultiGzDecoder::new(&mut data), limit),
    }
    .map_err(|error| match error.kind() {
        ErrorKind::UnexpectedEof => "the compressed data ends too early".to_string(),
        _ => "the compressed data is damaged or has another format".to_string(),
    })?;
    if out.len() > limit {
        return Err(format!("the data has more than {limit} bytes"));
    }
    if start.is_some() {
        let end = bytes.len() - data.len();
        return Ok(pair(from_bytes(out), Value::int(end as i64)));
    }
    if !data.is_empty() {
        return Err(format!("{} bytes follow the end of the compressed data", data.len()));
    }
    Ok(from_bytes(out))
}

fn error(message: String) -> Value {
    let ty = type_named("std::deflate", "DeflateError");
    Value::err(Value::record(ty, 0, vec![Value::str(message)]))
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "compress" => {
            native!(|a| { from_bytes(compress(a.value(0).as_bytes(), format_of(&a.value(1)))) })
        }
        "decompress" => native!(|a| decompress(a, None).unwrap_or_else(error)),
        "decompress_one" => native!(|a| {
            let start = a.value(3);
            decompress(a, Some(start)).unwrap_or_else(error)
        }),
        _ => return None,
    })
}
