/// Each descriptor identifies one independently erasable region in the driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    pub sector: u16,
    pub size: usize,
}

/// Operations are synchronous. Offsets are relative to the named page.
/// The driver handles addressing, controller unlocking and hardware errors.
pub trait Flash {
    type Error;
    fn read(&mut self, page: Page, offset: usize, dst: &mut [u8]) -> Result<(), Self::Error>;
    fn write(&mut self, page: Page, offset: usize, src: &[u8]) -> Result<(), Self::Error>;
    fn erase(&mut self, page: Page) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keys {
    /// Field width in bytes, including the C string terminator.
    Text(u8),
    U16,
}

#[derive(Clone, Copy, Debug)]
pub enum Key<'a> {
    Text(&'a str),
    U16(u16),
}

impl<'a> From<&'a str> for Key<'a> {
    fn from(value: &'a str) -> Self {
        Self::Text(value)
    }
}
impl From<u16> for Key<'_> {
    fn from(value: u16) -> Self {
        Self::U16(value)
    }
}

/// Layout of the packed C++ page and cell (little endian).
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub keys: Keys,
    pub value_bytes: u8,
    pub max_binary_cells: u8,
    pub state_bytes: u8,
    pub tag: u64,
    pub erased: u64,
    pub valid: u64,
    pub released: u64,
    /// Optional diagnostic hook, called when a page becomes active.
    pub on_page: Option<fn(Page, u32)>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            keys: Keys::Text(14),
            value_bytes: 8,
            max_binary_cells: 2,
            state_bytes: 4,
            tag: 0x35353535,
            erased: 0xffffffff,
            valid: 0xaaaaaaaa,
            released: 0,
            on_page: None,
        }
    }
}

impl Config {
    pub(crate) fn key_bytes(self) -> usize {
        match self.keys {
            Keys::Text(n) => n as usize,
            Keys::U16 => 2,
        }
    }
    pub(crate) fn width(self) -> usize {
        self.state_bytes as usize
    }
    pub(crate) fn page_header(self) -> usize {
        3 * self.width() + 4
    }
    /// Minimum scratch buffer length for this configuration.
    pub fn cell_size(self) -> usize {
        2 * self.width() + self.key_bytes() + 2 + self.value_bytes as usize
    }
    pub(crate) fn validate(self) -> bool {
        if !matches!(self.state_bytes, 1 | 2 | 4 | 8) {
            return false;
        }
        let mask = u64::MAX >> (64 - 8 * self.width());
        let erased_byte = self.erased as u8;
        self.key_bytes() > 0
            && matches!(self.value_bytes, 2 | 4 | 8)
            && self.cell_size() % self.width() == 0
            && self.max_binary_cells <= 253
            && (self.tag | self.erased | self.valid | self.released) & !mask == 0
            && self.erased == u64::from_le_bytes([erased_byte; 8]) & mask
            && self.tag != self.erased
            && self.valid != self.erased
            && self.valid != self.released
            && (self.erased ^ self.valid) & (self.valid ^ self.released) == 0
    }
}
