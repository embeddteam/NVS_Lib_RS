use nvs_flash::{Config, Error, Flash, Nvs, Page};

struct Ram([[u8; 256]; 2]);

impl Flash for Ram {
    type Error = &'static str;

    fn read(&mut self, page: Page, offset: usize, dst: &mut [u8]) -> Result<(), Self::Error> {
        dst.copy_from_slice(&self.0[usize::from(page.sector)][offset..offset + dst.len()]);
        Ok(())
    }

    fn write(&mut self, page: Page, offset: usize, src: &[u8]) -> Result<(), Self::Error> {
        let dst = &mut self.0[usize::from(page.sector)][offset..offset + src.len()];
        for (old, &new) in dst.iter_mut().zip(src) {
            if *old & new != new {
                return Err("write needs erase");
            }
            *old = new;
        }
        Ok(())
    }

    fn erase(&mut self, page: Page) -> Result<(), Self::Error> {
        self.0[usize::from(page.sector)].fill(0xff);
        Ok(())
    }
}

fn main() -> Result<(), Error<&'static str>> {
    let pages = [
        Page {
            sector: 0,
            size: 256,
        },
        Page {
            sector: 1,
            size: 256,
        },
    ];
    let mut flash = Ram([[0xff; 256]; 2]);
    let mut scratch = [0; 32];
    {
        let mut nvs = Nvs::open(&mut flash, &pages, Config::default(), &mut scratch)?;
        nvs.set("boots", 7u32)?;
        nvs.set_str("name", "sensor")?;
    }
    let mut nvs = Nvs::open(&mut flash, &pages, Config::default(), &mut scratch)?;
    assert_eq!(nvs.get::<u32>("boots")?, Some(7));
    assert_eq!(nvs.get_str("name", &mut [0; 16])?, Some("sensor"));
    Ok(())
}
