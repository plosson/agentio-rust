//! HTTP deflate is normally zlib-wrapped. Some servers send raw DEFLATE.
//! Decode lazily so status and redirect handling never read an unwanted body.
use flate2::{Decompress, FlushDecompress, Status};
use std::io::{self, BufRead, BufReader, Read};
use ureq::{
    Body, SendBody,
    http::{Request, Response, header},
    middleware::MiddlewareNext,
};

pub(super) const ACCEPT: &str = "gzip, deflate, br, zstd";

pub(super) fn decode(
    req: Request<SendBody>,
    next: MiddlewareNext,
) -> Result<Response<Body>, ureq::Error> {
    decode_body(next.handle(req)?)
}

// Keep ureq's automatic decompression disabled. Both transports must accept
// case-insensitive coding names and empty responses with a coding header.
pub(super) fn decode_body(response: Response<Body>) -> Result<Response<Body>, ureq::Error> {
    let Some(encoding) = response.headers().get(header::CONTENT_ENCODING) else {
        return Ok(response);
    };
    let codec = encoding.as_bytes().to_ascii_lowercase();
    if !matches!(codec.as_slice(), b"gzip" | b"br" | b"zstd" | b"deflate") {
        return Ok(response);
    }
    let (mut parts, body) = response.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.remove(header::CONTENT_ENCODING);
    let mut builder = Body::builder();
    if let Some(mime) = body.mime_type() {
        builder = builder.mime_type(mime);
    }
    if let Some(charset) = body.charset() {
        builder = builder.charset(charset);
    }
    let decoded = builder.reader(Decoded {
        wire: Some((codec, body.into_reader())),
        stream: Box::new(io::empty()),
    });
    Ok(Response::from_parts(parts, decoded))
}

struct Decoded {
    wire: Option<(Vec<u8>, ureq::BodyReader<'static>)>,
    stream: Box<dyn Read + Send + Sync>,
}

impl Read for Decoded {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        // Delay even the first byte until the caller requests the body.
        // An empty wire body has no compression frame to validate.
        if let Some((codec, wire)) = self.wire.take() {
            let mut reader = BufReader::new(wire);
            if reader.fill_buf()?.is_empty() {
                return Ok(0);
            }
            self.stream = match codec.as_slice() {
                b"zstd" => Box::new(zstd::stream::read::Decoder::with_buffer(reader)?),
                b"gzip" => Box::new(Gzip::new(reader)),
                b"br" => Box::new(brotli_decompressor::Decompressor::new(reader, 16 * 1024)),
                _ => Box::new(Deflate::new(reader)),
            };
        }
        self.stream.read(out)
    }
}

// A gzip file can contain multiple members and trailing zero padding.
// Validate each member (including its checksum) before skipping padding.
// Read to the HTTP boundary so a short transfer still fails.
struct Gzip<R: BufRead>(Option<flate2::bufread::GzDecoder<R>>);

impl<R: BufRead> Gzip<R> {
    fn new(source: R) -> Self {
        Self(Some(flate2::bufread::GzDecoder::new(source)))
    }
}

impl<R: BufRead> Read for Gzip<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while let Some(member) = self.0.as_mut() {
            let count = member.read(out)?;
            if count > 0 {
                return Ok(count);
            }
            let mut reader = self.0.take().unwrap().into_inner();
            loop {
                let bytes = reader.fill_buf()?;
                if bytes.is_empty() {
                    return Ok(0);
                }
                let zeros = bytes.iter().take_while(|&&b| b == 0).count();
                if zeros == 0 {
                    break;
                }
                reader.consume(zeros);
            }
            *self = Self::new(reader);
        }
        Ok(0)
    }
}

struct Deflate<R> {
    source: R,
    data: Box<[u8; 16384]>,
    start: usize,
    end: usize,
    stream: Option<Decompress>,
    done: bool,
}

impl<R: Read> Deflate<R> {
    fn new(source: R) -> Self {
        Self {
            source,
            data: Box::new([0; 16384]),
            start: 0,
            end: 0,
            stream: None,
            done: false,
        }
    }
}
impl<R: Read> Read for Deflate<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.done || out.is_empty() {
            return Ok(0);
        }
        if self.stream.is_none() {
            // The header can straddle two HTTP chunks.
            while self.end < 2 {
                let read = self.source.read(&mut self.data[self.end..])?;
                if read == 0 {
                    if self.end == 0 {
                        self.done = true;
                        return Ok(0);
                    }
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                self.end += read;
            }
            let header = u16::from_be_bytes([self.data[0], self.data[1]]);
            let zlib =
                self.data[0] & 15 == 8 && self.data[0] >> 4 <= 7 && header.is_multiple_of(31);
            self.stream = Some(Decompress::new(zlib));
        }
        let stream = self.stream.as_mut().unwrap();
        loop {
            if self.start == self.end {
                self.start = 0;
                self.end = self.source.read(&mut self.data[..])?;
            }
            let before = (stream.total_in(), stream.total_out());
            let flush = if self.end == 0 {
                FlushDecompress::Finish
            } else {
                FlushDecompress::None
            };
            let status = stream.decompress(&self.data[self.start..self.end], out, flush)?;
            self.start += (stream.total_in() - before.0) as usize;
            let written = (stream.total_out() - before.1) as usize;
            if status == Status::StreamEnd {
                // Fetch stops at the first DEFLATE stream. Discard any
                // buffered suffix and drain the rest to verify HTTP framing.
                io::copy(&mut self.source, &mut io::sink())?;
                self.done = true;
                return Ok(written);
            }
            if written != 0 {
                return Ok(written);
            }
            if stream.total_in() == before.0 {
                return Err(if self.end == 0 {
                    io::ErrorKind::UnexpectedEof
                } else {
                    io::ErrorKind::InvalidData
                }
                .into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{
        Compression,
        read::{DeflateEncoder, ZlibEncoder},
    };
    #[test]
    fn padded_gzip_members_and_incomplete_transfers() {
        use flate2::read::GzEncoder;
        let mut frame = Vec::new();
        GzEncoder::new(&b"abc"[..], Compression::fast())
            .read_to_end(&mut frame)
            .unwrap();
        let data = [frame.as_slice(), &frame, &[0; 31]].concat();
        let mut gzip = Gzip::new(BufReader::with_capacity(2, data.as_slice()));
        let mut bytes = Vec::new();
        gzip.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"abcabc");
        frame.pop();
        assert!(Gzip::new(frame.as_slice()).read_to_end(&mut bytes).is_err());
    }

    #[test]
    fn split_header_and_short_reads() {
        let bytes: Vec<_> = (0..180000).map(|i| (i % 251) as u8).collect();
        for wrapped in [true, false] {
            let mut wire = Vec::new();
            if wrapped {
                ZlibEncoder::new(bytes.as_slice(), Compression::fast())
                    .read_to_end(&mut wire)
                    .unwrap();
            } else {
                DeflateEncoder::new(bytes.as_slice(), Compression::fast())
                    .read_to_end(&mut wire)
                    .unwrap();
            }
            let mut decoder = Deflate::new(wire[..1].chain(&wire[1..]));
            let mut decoded = Vec::new();
            let mut buf = [0; 73];
            loop {
                let n = decoder.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                decoded.extend_from_slice(&buf[..n]);
            }
            assert_eq!(decoded, bytes);
            let mut cut = Deflate::new(&wire[..wire.len() - 2]);
            assert!(io::copy(&mut cut, &mut io::sink()).is_err());
        }
    }
}
