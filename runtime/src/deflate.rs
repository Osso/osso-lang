//! `std::deflate`.

use crate::native::{Native, count_of, native};
use crate::operations::type_named;
use crate::system::from_bytes;
use crate::value::Value;
use flate2::Compression;
use flate2::bufread::{
    DeflateDecoder, DeflateEncoder, GzEncoder, MultiGzDecoder, ZlibDecoder, ZlibEncoder,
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

fn decompress(mut data: &[u8], format: Format, limit: usize) -> Result<Vec<u8>, String> {
    let out = match format {
        Format::Raw => read(&mut DeflateDecoder::new(&mut data), limit),
        Format::Zlib => read(&mut ZlibDecoder::new(&mut data), limit),
        Format::Gzip => read(&mut MultiGzDecoder::new(&mut data), limit),
    }
    .map_err(|error| match error.kind() {
        ErrorKind::UnexpectedEof => "the compressed data ends too early".to_string(),
        _ => "the compressed data is damaged or has another format".to_string(),
    })?;
    if out.len() > limit {
        return Err(format!("the data has more than {limit} bytes"));
    }
    if !data.is_empty() {
        return Err(format!("{} bytes follow the end of the compressed data", data.len()));
    }
    Ok(out)
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "compress" => {
            native!(|a| { from_bytes(compress(a.value(0).as_bytes(), format_of(&a.value(1)))) })
        }
        "decompress" => native!(|a| {
            let (data, limit) = (a.value(0), count_of(&a.value(2)));
            match decompress(data.as_bytes(), format_of(&a.value(1)), limit) {
                Ok(data) => from_bytes(data),
                Err(message) => {
                    let error = type_named("std::deflate", "DeflateError");
                    Value::err(Value::record(error, 0, vec![Value::str(message)]))
                }
            }
        }),
        _ => return None,
    })
}
