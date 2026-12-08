//! Chunked stable-memory arena for principal document payloads with optional
//! raw deflate compression.
//!
//! Each chunk is 256 bytes (`next: u32` big-endian + 252 bytes of payload), so
//! `u32` chunk IDs address up to 1 TiB (twice the IC 500 GiB canister cap).
//! Slot 0 holds the arena header and live document-byte accounting counters,
//! avoiding extra `StableCell` config writes on every publication.
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use ic_stable_structures::Memory;
use std::borrow::Cow;
use std::io::{Read, Write};

const PAGE: u64 = 65_536;
const CHUNK_SIZE: usize = 256;
const PAYLOAD_SIZE: usize = CHUNK_SIZE - 4;
const MAGIC: &[u8; 4] = b"DBLB";
const VERSION: u8 = 1;
const HEADER_LEN: usize = 48;

/// Uncompressed exact document bytes.
pub(crate) const CODEC_RAW: u8 = 0;
/// Raw RFC 1951 deflate bytes that decompress to the exact document bytes.
pub(crate) const CODEC_DEFLATE: u8 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BlobChain {
    pub(crate) head: u32,
    pub(crate) tail: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BlobCounters {
    pub(crate) compressed_documents: u64,
    pub(crate) raw_document_bytes: u64,
    pub(crate) stored_document_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    next_id: u32,
    free_head: u32,
    free_count: u32,
    counters: BlobCounters,
}

impl Default for Header {
    fn default() -> Self {
        Self {
            next_id: 1,
            free_head: 0,
            free_count: 0,
            counters: BlobCounters::default(),
        }
    }
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().expect("u32"))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(bytes[at..at + 8].try_into().expect("u64"))
}

fn grow_to<M: Memory>(mem: &M, end: u64) {
    let pages = end.div_ceil(PAGE);
    if pages > mem.size() {
        assert!(mem.grow(pages - mem.size()) >= 0, "blob arena memory");
    }
}

/// Pay the decompression cost on reads only when deflate saves at least one chunk.
pub(crate) fn encode_document(raw: &[u8]) -> (u8, Cow<'_, [u8]>) {
    let raw_chunks = raw.len().div_ceil(PAYLOAD_SIZE);
    if raw_chunks > 1 {
        let mut encoder =
            DeflateEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::default());
        if encoder.write_all(raw).is_ok()
            && let Ok(compressed) = encoder.finish()
            && compressed.len().div_ceil(PAYLOAD_SIZE) < raw_chunks
        {
            return (CODEC_DEFLATE, Cow::Owned(compressed));
        }
    }
    (CODEC_RAW, Cow::Borrowed(raw))
}

/// Reconstruct the exact `raw_len` document bytes using the stored codec tag.
pub(crate) fn decode_document(codec: u8, stored: Vec<u8>, raw_len: usize) -> Vec<u8> {
    match codec {
        CODEC_RAW => {
            assert_eq!(stored.len(), raw_len, "raw document length mismatch");
            stored
        }
        CODEC_DEFLATE => {
            let mut out = Vec::with_capacity(raw_len);
            let limit = (raw_len as u64).saturating_add(1);
            DeflateDecoder::new(stored.as_slice())
                .take(limit)
                .read_to_end(&mut out)
                .expect("corrupt compressed document");
            assert_eq!(out.len(), raw_len, "inflated document length mismatch");
            out
        }
        _ => panic!("unsupported document codec {codec}"),
    }
}

pub(crate) struct BlobStore<M: Memory> {
    mem: M,
}

impl<M: Memory> BlobStore<M> {
    pub(crate) fn new(mem: M) -> Self {
        Self { mem }
    }

    pub(crate) fn pages(&self) -> u64 {
        self.mem.size()
    }

    pub(crate) fn counters(&self) -> BlobCounters {
        self.read_header().counters
    }

    fn read_header(&self) -> Header {
        if self.mem.size() == 0 {
            return Header::default();
        }
        let mut buf = [0u8; HEADER_LEN];
        self.mem.read(0, &mut buf);
        if buf[0..4] == [0; 4] {
            return Header::default();
        }
        assert_eq!(&buf[0..4], MAGIC, "blob arena header magic");
        assert_eq!(buf[4], VERSION, "blob arena header version");
        Header {
            next_id: u32_at(&buf, 8),
            free_head: u32_at(&buf, 12),
            free_count: u32_at(&buf, 16),
            counters: BlobCounters {
                compressed_documents: u64_at(&buf, 24),
                raw_document_bytes: u64_at(&buf, 32),
                stored_document_bytes: u64_at(&buf, 40),
            },
        }
    }

    fn write_header(&mut self, h: &Header) {
        grow_to(&self.mem, CHUNK_SIZE as u64);
        let mut buf = [0u8; HEADER_LEN];
        buf[0..4].copy_from_slice(MAGIC);
        buf[4] = VERSION;
        buf[8..12].copy_from_slice(&h.next_id.to_be_bytes());
        buf[12..16].copy_from_slice(&h.free_head.to_be_bytes());
        buf[16..20].copy_from_slice(&h.free_count.to_be_bytes());
        buf[24..32].copy_from_slice(&h.counters.compressed_documents.to_be_bytes());
        buf[32..40].copy_from_slice(&h.counters.raw_document_bytes.to_be_bytes());
        buf[40..48].copy_from_slice(&h.counters.stored_document_bytes.to_be_bytes());
        self.mem.write(0, &buf);
    }

    fn read_next(&self, id: u32) -> u32 {
        let mut buf = [0u8; 4];
        self.mem.read(u64::from(id) * CHUNK_SIZE as u64, &mut buf);
        u32::from_be_bytes(buf)
    }

    /// Persist `data`, optionally reclaim `old` `(chain, stored_len, raw_len, compressed)`,
    /// and update live accounting counters with a single header write.
    pub(crate) fn replace(
        &mut self,
        data: &[u8],
        raw_len: usize,
        compressed: bool,
        old: Option<(BlobChain, usize, usize, bool)>,
    ) -> BlobChain {
        let mut header = self.read_header();
        if let Some((old_chain, old_stored, old_raw, old_compressed)) = old {
            self.splice_free(&mut header, old_chain, old_stored);
            header.counters.raw_document_bytes = header
                .counters
                .raw_document_bytes
                .saturating_sub(old_raw as u64);
            header.counters.stored_document_bytes = header
                .counters
                .stored_document_bytes
                .saturating_sub(old_stored as u64);
            if old_compressed {
                header.counters.compressed_documents =
                    header.counters.compressed_documents.saturating_sub(1);
            }
        }
        let chain = self.alloc_and_write(&mut header, data);
        header.counters.raw_document_bytes = header
            .counters
            .raw_document_bytes
            .saturating_add(raw_len as u64);
        header.counters.stored_document_bytes = header
            .counters
            .stored_document_bytes
            .saturating_add(data.len() as u64);
        if compressed {
            header.counters.compressed_documents =
                header.counters.compressed_documents.saturating_add(1);
        }
        self.write_header(&header);
        chain
    }

    fn alloc_and_write(&mut self, header: &mut Header, data: &[u8]) -> BlobChain {
        if data.is_empty() {
            return BlobChain::default();
        }
        let needed = data.len().div_ceil(PAYLOAD_SIZE);
        let needed_u32 = u32::try_from(needed).expect("blob chunk count");
        // Contiguous fast path when the free list is empty: single stable write.
        if header.free_head == 0 {
            let start = header.next_id;
            let end_id = start.checked_add(needed_u32).expect("blob arena capacity");
            grow_to(&self.mem, u64::from(end_id) * CHUNK_SIZE as u64);
            let mut buf = vec![0u8; needed * CHUNK_SIZE];
            for (index, piece) in data.chunks(PAYLOAD_SIZE).enumerate() {
                let next = if index + 1 == needed {
                    0
                } else {
                    start + index as u32 + 1
                };
                let base = index * CHUNK_SIZE;
                buf[base..base + 4].copy_from_slice(&next.to_be_bytes());
                buf[base + 4..base + 4 + piece.len()].copy_from_slice(piece);
            }
            self.mem.write(u64::from(start) * CHUNK_SIZE as u64, &buf);
            header.next_id = end_id;
            return BlobChain {
                head: start,
                tail: end_id - 1,
            };
        }
        let mut ids = Vec::with_capacity(needed);
        while ids.len() < needed && header.free_head != 0 {
            let id = header.free_head;
            assert!(id < header.next_id, "corrupt blob free chunk {id}");
            header.free_head = self.read_next(id);
            header.free_count = header.free_count.checked_sub(1).expect("blob free count");
            ids.push(id);
        }
        let fresh = needed - ids.len();
        if fresh > 0 {
            let start = header.next_id;
            let end_id = start
                .checked_add(fresh as u32)
                .expect("blob arena capacity");
            grow_to(&self.mem, u64::from(end_id) * CHUNK_SIZE as u64);
            for offset in 0..fresh as u32 {
                ids.push(start + offset);
            }
            header.next_id = end_id;
        }
        let mut chunk = [0u8; CHUNK_SIZE];
        for (index, (&id, piece)) in ids.iter().zip(data.chunks(PAYLOAD_SIZE)).enumerate() {
            let next = ids.get(index + 1).copied().unwrap_or(0);
            chunk.fill(0);
            chunk[0..4].copy_from_slice(&next.to_be_bytes());
            chunk[4..4 + piece.len()].copy_from_slice(piece);
            self.mem.write(u64::from(id) * CHUNK_SIZE as u64, &chunk);
        }
        BlobChain {
            head: ids[0],
            tail: ids[needed - 1],
        }
    }

    fn splice_free(&mut self, header: &mut Header, chain: BlobChain, stored_len: usize) {
        if stored_len == 0 {
            assert_eq!(chain, BlobChain::default(), "empty blob chain");
            return;
        }
        let expected = stored_len.div_ceil(PAYLOAD_SIZE);
        assert!(
            chain.head != 0 && chain.head < header.next_id,
            "corrupt blob head"
        );
        let mut tail = chain.tail;
        if tail == 0 {
            // Early schema 8 indexes left the tail field zero. Walk an old
            // chain once, on its first replacement.
            tail = chain.head;
            for _ in 1..expected {
                assert!(tail != 0 && tail < header.next_id, "corrupt blob chain");
                tail = self.read_next(tail);
            }
        }
        assert!(tail != 0 && tail < header.next_id, "corrupt blob tail");
        if expected == 1 {
            assert_eq!(chain.head, tail, "single-chunk blob head/tail mismatch");
        }
        assert_eq!(self.read_next(tail), 0, "blob tail has successor");
        self.mem.write(
            u64::from(tail) * CHUNK_SIZE as u64,
            &header.free_head.to_be_bytes(),
        );
        header.free_head = chain.head;
        header.free_count = header
            .free_count
            .checked_add(expected as u32)
            .expect("blob free count overflow");
    }

    /// Read `stored_len` bytes starting at `head`.
    pub(crate) fn read(&self, head: u32, stored_len: usize) -> Vec<u8> {
        if stored_len == 0 {
            assert_eq!(head, 0, "empty blob has nonzero head");
            return Vec::new();
        }
        let limit = self.mem.size() * PAGE;
        let expected = stored_len.div_ceil(PAYLOAD_SIZE);
        let mut out = Vec::with_capacity(stored_len);
        let mut chunk = [0u8; CHUNK_SIZE];
        let mut cur = head;
        for _ in 0..expected {
            assert_ne!(cur, 0, "truncated blob chain");
            let offset = u64::from(cur) * CHUNK_SIZE as u64;
            assert!(
                offset + CHUNK_SIZE as u64 <= limit,
                "blob chunk out of bounds"
            );
            self.mem.read(offset, &mut chunk);
            cur = u32_at(&chunk, 0);
            let take = (stored_len - out.len()).min(PAYLOAD_SIZE);
            out.extend_from_slice(&chunk[4..4 + take]);
        }
        assert_eq!(cur, 0, "blob chain longer than stored length");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ic_stable_structures::VectorMemory;

    #[test]
    fn blob_store_allocates_reads_replaces_and_reuses_free_chunks() {
        let mut store = BlobStore::new(VectorMemory::default());
        assert_eq!(store.read(0, 0), Vec::<u8>::new());

        let first = vec![0xab; 700]; // 3 chunks
        let h1 = store.replace(&first, 700, false, None);
        assert_eq!(h1, BlobChain { head: 1, tail: 3 });
        assert_eq!(store.read(h1.head, first.len()), first);
        assert_eq!(store.read_header().next_id, 4);

        let second = vec![0xcd; 200]; // 1 chunk
        let h2 = store.replace(&second, 500, true, None);
        assert_eq!(h2, BlobChain { head: 4, tail: 4 });
        assert_eq!(store.read(h2.head, second.len()), second);

        // Shrink `first` from 3 chunks to 2 chunks: frees 3, pops 2, leaves 1 free.
        let smaller = vec![0x11; 300];
        let old_chain = BlobChain { tail: 0, ..h1 };
        let h1_new = store.replace(
            &smaller,
            300,
            false,
            Some((old_chain, first.len(), 700, false)),
        );
        assert_eq!(h1_new, BlobChain { head: 1, tail: 2 });
        assert_eq!(store.read(h1_new.head, smaller.len()), smaller);
        assert_eq!(store.read(h2.head, second.len()), second);
        let hdr = store.read_header();
        assert_eq!(hdr.next_id, 5);
        assert_eq!(hdr.free_count, 1);
        assert_eq!(
            hdr.counters,
            BlobCounters {
                compressed_documents: 1,
                raw_document_bytes: 800,
                stored_document_bytes: 500,
            }
        );

        // Spill across the 1 remaining free chunk plus 2 fresh chunks.
        let bigger = (0..600).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let h3 = store.replace(&bigger, 600, false, None);
        assert_eq!(h3, BlobChain { head: 3, tail: 6 });
        assert_eq!(store.read(h3.head, bigger.len()), bigger);
        let hdr = store.read_header();
        assert_eq!(hdr.free_count, 0);
        assert_eq!(hdr.next_id, 7);
        let shrunk = store.replace(
            b"x",
            1,
            false,
            Some((h3, bigger.len(), bigger.len(), false)),
        );
        assert_eq!(store.read(shrunk.head, 1), b"x");
        assert_eq!(store.read(h2.head, second.len()), second);
        assert_eq!(store.read_header().free_count, 2);
    }

    #[test]
    fn deflate_codec_compresses_json_and_keeps_incompressible_raw() {
        let repeated = format!(
            "{{\"aliases\":[\"https://dmsg.net/abc\"],\"controllers\":[{}]}}",
            vec!["{\"source\":\"https://dmsg.net\",\"delegation\":\"*\"}"; 16].join(",")
        );
        let (codec, encoded) = encode_document(repeated.as_bytes());
        assert_eq!(codec, CODEC_DEFLATE);
        assert!(encoded.len() * 3 < repeated.len());
        assert_eq!(
            decode_document(codec, encoded.into_owned(), repeated.len()),
            repeated.as_bytes()
        );

        let tiny = b"{}";
        let (codec, encoded) = encode_document(tiny);
        assert_eq!(codec, CODEC_RAW);
        assert_eq!(encoded.as_ref(), tiny);
        assert_eq!(
            decode_document(codec, encoded.into_owned(), tiny.len()),
            tiny
        );

        // A smaller encoding that occupies the same arena slots would only
        // add work to each read. Cover both the one-chunk and two-chunk cases.
        assert_eq!(encode_document(&[b'a'; PAYLOAD_SIZE]).0, CODEC_RAW);
        let same_chunks: Vec<u8> = (0..=255).cycle().take(480).collect();
        assert_eq!(encode_document(&same_chunks).0, CODEC_RAW);
    }

    #[test]
    #[should_panic(expected = "corrupt blob head")]
    fn splice_free_rejects_zero_head_with_nonzero_tail() {
        let mut store = BlobStore::new(VectorMemory::default());
        let chain = store.replace(b"hello", 5, false, None);
        store.replace(
            b"world",
            5,
            false,
            Some((
                BlobChain {
                    head: 0,
                    tail: chain.tail,
                },
                5,
                5,
                false,
            )),
        );
    }

    #[test]
    #[should_panic(expected = "single-chunk blob head/tail mismatch")]
    fn splice_free_rejects_mismatched_single_chunk_head_and_tail() {
        let mut store = BlobStore::new(VectorMemory::default());
        let first = store.replace(b"a", 1, false, None);
        let second = store.replace(b"b", 1, false, None);
        store.replace(
            b"c",
            1,
            false,
            Some((
                BlobChain {
                    head: first.head,
                    tail: second.tail,
                },
                1,
                1,
                false,
            )),
        );
    }
}
