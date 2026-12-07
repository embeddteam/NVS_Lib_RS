#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]

mod config;
mod value;
pub use config::{Config, Flash, Key, Keys, Page};
pub use value::Scalar;

const ARRAY: u8 = 12;
#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Flash(E),
    InvalidConfig,
    InvalidKey,
    ValueTooLarge,
    BufferTooSmall {
        needed: usize,
    },
    TypeMismatch,
    InvalidString,
    Full,
    Corrupt,
    /// A driver mutation failed. Drop the handle and open the pages again.
    ReopenRequired,
}

fn number(bytes: &[u8]) -> u64 {
    let mut word = [0; 8];
    word[..bytes.len()].copy_from_slice(bytes);
    u64::from_le_bytes(word)
}

#[derive(Clone, Copy)]
struct Record {
    offset: usize,
    size: usize,
    live: bool,
}
enum Slot {
    Record(Record),
    End { clean: bool },
}

enum Value<'a> {
    Scalar(u8, [u8; 8]),
    Array(&'a [u8], bool),
}
impl Value<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Scalar(..) => 0,
            Self::Array(data, nul) => data.len().saturating_add(*nul as usize),
        }
    }
}

/// Borrows a driver, its page descriptors and one cell of scratch storage.
pub struct Nvs<'a, F: Flash> {
    flash: &'a mut F,
    pages: &'a [Page],
    buf: &'a mut [u8],
    cfg: Config,
    active: usize,
    generation: u32,
    failed: bool,
}

impl<'a, F: Flash> Nvs<'a, F> {
    /// Mount the newest committed page, or initialize an erased region.
    pub fn open(
        flash: &'a mut F,
        pages: &'a [Page],
        cfg: Config,
        scratch: &'a mut [u8],
    ) -> Result<Self, Error<F::Error>> {
        let cell = cfg.cell_size();
        if !cfg.validate()
            || pages.len() < 2
            || pages.iter().enumerate().any(|(i, p)| {
                p.size < cfg.page_header() + cell
                    || pages[..i].iter().any(|other| other.sector == p.sector)
            })
        {
            return Err(Error::InvalidConfig);
        }
        let buf = scratch
            .get_mut(..cell)
            .ok_or(Error::BufferTooSmall { needed: cell })?;
        let mut nvs = Self {
            flash,
            pages,
            buf,
            cfg,
            active: 0,
            generation: 0,
            failed: false,
        };
        let w = cfg.width();
        let mut found = false;
        for (i, &page) in pages.iter().enumerate() {
            let mut header = [0; 28];
            let header = &mut header[..cfg.page_header()];
            nvs.flash.read(page, 0, header).map_err(Error::Flash)?;
            if number(&header[..w]) == cfg.tag && number(&header[w + 4 + w..]) == cfg.valid {
                let seq = number(&header[w..w + 4]) as u32;
                if !found || (seq.wrapping_sub(nvs.generation) as i32) > 0 {
                    found = true;
                    nvs.active = i;
                    nvs.generation = seq;
                }
            }
        }
        if !found {
            // Only the first header may contain an interrupted initial commit.
            let initial = nvs.page_header(0);
            let erased = cfg.erased as u8;
            for (i, &page) in pages.iter().enumerate() {
                let mut offset = 0;
                while offset < page.size {
                    let len = cell.min(page.size - offset);
                    nvs.flash
                        .read(page, offset, &mut nvs.buf[..len])
                        .map_err(Error::Flash)?;
                    for (j, &b) in nvs.buf[..len].iter().enumerate() {
                        let wanted = if i == 0 && offset + j < cfg.page_header() {
                            initial[offset + j]
                        } else {
                            erased
                        };
                        if (b ^ erased) & !(wanted ^ erased) != 0 {
                            return Err(Error::Corrupt);
                        }
                    }
                    offset += len;
                }
            }
            nvs.erase(0)?;
            nvs.commit_page(0, 0)?;
        }
        if let Some(log) = cfg.on_page {
            log(pages[nvs.active], nvs.generation);
        }
        Ok(nvs)
    }

    fn page_header(&self, seq: u32) -> [u8; 28] {
        let cfg = self.cfg;
        let w = cfg.width();
        let mut h = [cfg.erased as u8; 28];
        h[..w].copy_from_slice(&cfg.tag.to_le_bytes()[..w]);
        h[w..w + 4].copy_from_slice(&seq.to_le_bytes());
        h[w + 4 + w..cfg.page_header()].copy_from_slice(&cfg.valid.to_le_bytes()[..w]);
        h
    }

    fn checked(&self) -> Result<(), Error<F::Error>> {
        if self.failed {
            Err(Error::ReopenRequired)
        } else {
            Ok(())
        }
    }
    fn erase(&mut self, index: usize) -> Result<(), Error<F::Error>> {
        self.flash.erase(self.pages[index]).map_err(|e| {
            self.failed = true;
            Error::Flash(e)
        })
    }
    fn write(&mut self, index: usize, offset: usize, data: &[u8]) -> Result<(), Error<F::Error>> {
        self.flash
            .write(self.pages[index], offset, data)
            .map_err(|e| {
                self.failed = true;
                Error::Flash(e)
            })
    }
    fn write_buffer(
        &mut self,
        index: usize,
        offset: usize,
        len: usize,
    ) -> Result<(), Error<F::Error>> {
        self.flash
            .write(self.pages[index], offset, &self.buf[..len])
            .map_err(|e| {
                self.failed = true;
                Error::Flash(e)
            })
    }
    fn commit_page(&mut self, index: usize, seq: u32) -> Result<(), Error<F::Error>> {
        let h = self.page_header(seq);
        let end = self.cfg.page_header();
        let state = end - self.cfg.width();
        self.write(index, 0, &h[..state])?;
        self.write(index, state, &h[state..end])
    }

    // Skip uncommitted records with a complete extent. A torn extent seals the tail.
    fn slot(&mut self, offset: usize) -> Result<Slot, Error<F::Error>> {
        self.checked()?;
        let page = self.pages[self.active];
        let cfg = self.cfg;
        let cell = self.buf.len();
        if page.size - offset < cell {
            return Ok(Slot::End { clean: true });
        }
        self.flash
            .read(page, offset, self.buf)
            .map_err(Error::Flash)?;
        let state = number(&self.buf[cell - cfg.width()..]);
        let n = self.buf[cfg.width() + cfg.key_bytes()] as usize;
        if number(&self.buf[..cfg.width()]) != cfg.tag
            || !(1..255).contains(&n)
            || n > (page.size - offset) / cell
        {
            if state == cfg.erased {
                return Ok(Slot::End {
                    clean: self.buf.iter().all(|&b| b == cfg.erased as u8),
                });
            }
            return Err(Error::Corrupt);
        }
        if state == cfg.valid {
            let v = self.value_offset();
            let valid_extent = match self.buf[v - 1] {
                1..=11 => n == 1,
                ARRAY => {
                    let len = number(&self.buf[v..v + 2]) as usize;
                    // Older writers reserved an extra block for exact multiples, including zero.
                    n == 1 + len.div_ceil(cell) || n == 2 + len / cell
                }
                _ => false,
            };
            if !valid_extent {
                return Err(Error::Corrupt);
            }
        }
        Ok(Slot::Record(Record {
            offset,
            size: n * cell,
            live: state == cfg.valid,
        }))
    }

    fn validate_key(&self, key: Key<'_>) -> Result<(), Error<F::Error>> {
        match (self.cfg.keys, key) {
            (Keys::U16, Key::U16(_)) => Ok(()),
            (Keys::Text(n), Key::Text(s)) if s.len() < n as usize && !s.as_bytes().contains(&0) => {
                Ok(())
            }
            _ => Err(Error::InvalidKey),
        }
    }
    fn matches(&self, key: Key<'_>) -> bool {
        let start = self.cfg.width();
        let field = &self.buf[start..start + self.cfg.key_bytes()];
        match key {
            Key::U16(k) => field == k.to_le_bytes(),
            Key::Text(s) => field.starts_with(s.as_bytes()) && field.get(s.len()) == Some(&0),
        }
    }
    fn find(&mut self, key: Key<'_>) -> Result<Option<Record>, Error<F::Error>> {
        self.validate_key(key)?;
        let mut off = self.cfg.page_header();
        let mut latest = None;
        while let Slot::Record(r) = self.slot(off)? {
            if r.live && self.matches(key) {
                latest = Some(r);
            }
            off += r.size;
        }
        if let Some(r) = latest {
            self.slot(r.offset)?;
        }
        Ok(latest)
    }
    fn value_offset(&self) -> usize {
        self.cfg.width() + self.cfg.key_bytes() + 2
    }
    pub fn get<'k, T: Scalar>(
        &mut self,
        key: impl Into<Key<'k>>,
    ) -> Result<Option<T>, Error<F::Error>> {
        if self.find(key.into())?.is_none() {
            return Ok(None);
        }
        let v = self.value_offset();
        if self.buf[v - 1] != T::TAG {
            return Err(Error::TypeMismatch);
        }
        T::decode(&self.buf[v..v + self.cfg.value_bytes as usize])
            .map(Some)
            .ok_or(Error::Corrupt)
    }
    pub fn set<'k, T: Scalar>(
        &mut self,
        key: impl Into<Key<'k>>,
        value: T,
    ) -> Result<(), Error<F::Error>> {
        if core::mem::size_of::<T>() > self.cfg.value_bytes as usize {
            return Err(Error::ValueTooLarge);
        }
        let mut bytes = [0; 8];
        value.encode(&mut bytes);
        self.put(key.into(), Value::Scalar(T::TAG, bytes))
    }
    pub fn set_bytes<'k>(
        &mut self,
        key: impl Into<Key<'k>>,
        data: &[u8],
    ) -> Result<(), Error<F::Error>> {
        self.put(key.into(), Value::Array(data, false))
    }
    pub fn set_str<'k>(&mut self, key: impl Into<Key<'k>>, s: &str) -> Result<(), Error<F::Error>> {
        if s.as_bytes().contains(&0) {
            return Err(Error::InvalidString);
        }
        self.put(key.into(), Value::Array(s.as_bytes(), true))
    }
    pub fn get_bytes<'k>(
        &mut self,
        key: impl Into<Key<'k>>,
        out: &mut [u8],
    ) -> Result<Option<usize>, Error<F::Error>> {
        let Some(r) = self.find(key.into())? else {
            return Ok(None);
        };
        let v = self.value_offset();
        if self.buf[v - 1] != ARRAY {
            return Err(Error::TypeMismatch);
        }
        let len = number(&self.buf[v..v + 2]) as usize;
        let cell = self.buf.len();
        if len > r.size - cell {
            return Err(Error::Corrupt);
        }
        let dst = out
            .get_mut(..len)
            .ok_or(Error::BufferTooSmall { needed: len })?;
        if len > 0 {
            self.flash
                .read(self.pages[self.active], r.offset + cell, dst)
                .map_err(Error::Flash)?;
        }
        Ok(Some(len))
    }
    pub fn get_str<'b, 'k>(
        &mut self,
        key: impl Into<Key<'k>>,
        out: &'b mut [u8],
    ) -> Result<Option<&'b str>, Error<F::Error>> {
        let Some(len) = self.get_bytes(key, out)? else {
            return Ok(None);
        };
        let s =
            core::ffi::CStr::from_bytes_with_nul(&out[..len]).map_err(|_| Error::InvalidString)?;
        s.to_str().map(Some).map_err(|_| Error::InvalidString)
    }

    fn append(
        &mut self,
        index: usize,
        offset: usize,
        key: Key<'_>,
        value: &Value<'_>,
        blocks: usize,
    ) -> Result<(), Error<F::Error>> {
        let cfg = self.cfg;
        let w = cfg.width();
        let cell = self.buf.len();
        let v = self.value_offset();
        self.buf.fill(0);
        self.buf[..w].copy_from_slice(&cfg.tag.to_le_bytes()[..w]);
        match key {
            Key::Text(s) => self.buf[w..w + s.len()].copy_from_slice(s.as_bytes()),
            Key::U16(k) => self.buf[w..w + 2].copy_from_slice(&k.to_le_bytes()),
        }
        self.buf[v - 2] = blocks as u8;
        match value {
            Value::Scalar(tag, bytes) => {
                self.buf[v - 1] = *tag;
                self.buf[v..cell - w].copy_from_slice(&bytes[..cfg.value_bytes as usize]);
            }
            Value::Array(..) => {
                self.buf[v - 1] = ARRAY;
                self.buf[v..v + 2].copy_from_slice(&(value.len() as u16).to_le_bytes());
            }
        }
        self.write_buffer(index, offset, cell - w)?;
        if let Value::Array(data, _) = value {
            for block in 0..blocks - 1 {
                let start = block * cell;
                let len = cell.min(data.len().saturating_sub(start));
                self.buf.fill(0);
                self.buf[..len].copy_from_slice(&data[start..start + len]);
                self.write_buffer(index, offset + (block + 1) * cell, cell)?;
            }
        }
        self.write(index, offset + (cell - w), &cfg.valid.to_le_bytes()[..w])
    }

    fn release_matches(&mut self, key: Key<'_>, end: usize) -> Result<bool, Error<F::Error>> {
        let mut offset = self.cfg.page_header();
        let mut removed = false;
        while offset < end {
            let Slot::Record(r) = self.slot(offset)? else {
                break;
            };
            if r.live && self.matches(key) {
                let w = self.cfg.width();
                self.write(
                    self.active,
                    offset + (self.buf.len() - w),
                    &self.cfg.released.to_le_bytes()[..w],
                )?;
                removed = true;
            }
            offset += r.size;
        }
        Ok(removed)
    }
    pub fn remove<'k>(&mut self, key: impl Into<Key<'k>>) -> Result<bool, Error<F::Error>> {
        let key = key.into();
        // Validate the whole page before releasing the first matching record.
        if self.find(key)?.is_none() {
            return Ok(false);
        }
        self.release_matches(key, self.pages[self.active].size)
    }
    fn activate(&mut self, next: usize) -> Result<(), Error<F::Error>> {
        let seq = self.generation.wrapping_add(1);
        self.commit_page(next, seq)?;
        let w = self.cfg.width();
        self.write(
            self.active,
            self.cfg.page_header() - w,
            &self.cfg.released.to_le_bytes()[..w],
        )?;
        self.active = next;
        self.generation = seq;
        if let Some(log) = self.cfg.on_page {
            log(self.pages[next], seq);
        }
        Ok(())
    }
    fn put(&mut self, key: Key<'_>, value: Value<'_>) -> Result<(), Error<F::Error>> {
        self.validate_key(key)?;
        let cell = self.buf.len();
        let len = value.len();
        let extra = len.div_ceil(cell);
        if extra > self.cfg.max_binary_cells as usize || len > u16::MAX as usize {
            return Err(Error::ValueTooLarge);
        }
        let blocks = 1 + extra;
        let size = cell.checked_mul(blocks).ok_or(Error::ValueTooLarge)?;
        let header = self.cfg.page_header();
        let mut offset = header;
        let mut retained = header;
        let mut replacing = false;
        let clean = loop {
            match self.slot(offset)? {
                Slot::End { clean } => break clean,
                Slot::Record(r) => {
                    if r.live {
                        if self.matches(key) {
                            replacing = true;
                        } else {
                            retained += r.size;
                        }
                    }
                    offset += r.size;
                }
            }
        };
        if clean && size <= self.pages[self.active].size - offset {
            self.append(self.active, offset, key, &value, blocks)?;
            if replacing {
                self.release_matches(key, offset)?;
            }
            return Ok(());
        }
        let next = (self.active + 1) % self.pages.len();
        if retained
            .checked_add(size)
            .is_none_or(|n| n > self.pages[next].size)
        {
            return Err(Error::Full);
        }
        self.erase(next)?;
        let mut dst = header;
        let mut src = header;
        while src < offset {
            let Slot::Record(r) = self.slot(src)? else {
                return Err(Error::Corrupt);
            };
            if r.live && !self.matches(key) {
                for pos in (src..src + r.size).step_by(cell) {
                    self.flash
                        .read(self.pages[self.active], pos, self.buf)
                        .map_err(Error::Flash)?;
                    self.write_buffer(next, dst, cell)?;
                    dst += cell;
                }
            }
            src += r.size;
        }
        self.append(next, dst, key, &value, blocks)?;
        self.activate(next)
    }
    /// Free bytes on the current page after reclaiming released cells.
    pub fn available_bytes(&mut self) -> Result<usize, Error<F::Error>> {
        let mut offset = self.cfg.page_header();
        let mut free = self.pages[self.active].size - offset;
        while let Slot::Record(r) = self.slot(offset)? {
            if r.live {
                free -= r.size;
            }
            offset += r.size;
        }
        Ok(free)
    }
    pub fn available_blocks(&mut self) -> Result<usize, Error<F::Error>> {
        Ok(self.available_bytes()? / self.buf.len())
    }
    /// Commit an empty page before erasing previously stored settings.
    pub fn clear(&mut self) -> Result<(), Error<F::Error>> {
        self.checked()?;
        let next = (self.active + 1) % self.pages.len();
        self.erase(next)?;
        self.activate(next)?;
        for i in 0..self.pages.len() {
            if i != next {
                self.erase(i)?;
            }
        }
        Ok(())
    }
}
