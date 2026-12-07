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
    let mut name_buf = [0; 16];
    let mut calibration_buf = [0; 8];
    let calibration = [0x10, 0x24, 0x3f];
    let config = Config {
        on_page: Some(|page, generation| {
            println!("   Активный сектор {}, поколение {generation}", page.sector);
        }),
        ..Config::default()
    };

    {
        println!("1. Открываем пустое хранилище в ОЗУ");
        let mut nvs = Nvs::open(&mut flash, &pages, config, &mut scratch)?;
        let previous = nvs.get::<u32>("boots")?;
        println!(
            "   boots = {previous:?}, свободных блоков — {}",
            nvs.available_blocks()?
        );
        assert_eq!(previous, None);

        println!("2. Сохраняем номер запуска, имя датчика и байты калибровки");
        nvs.set("boots", previous.unwrap_or(0) + 1)?;
        nvs.set_str("name", "sensor")?;
        nvs.set_bytes("calibration", &calibration)?;
        println!(
            "   После записи свободно блоков — {}",
            nvs.available_blocks()?
        );
    }

    println!("3. Имитируем новый запуск и читаем настройки с тех же страниц");
    let mut nvs = Nvs::open(&mut flash, &pages, config, &mut scratch)?;
    let boots = nvs.get::<u32>("boots")?;
    let name = nvs.get_str("name", &mut name_buf)?;
    let data = nvs
        .get_bytes("calibration", &mut calibration_buf)?
        .map(|len| &calibration_buf[..len]);
    println!("   boots = {boots:?}, name = {name:?}, calibration = {data:02x?}");
    assert_eq!(boots, Some(1));
    assert_eq!(name, Some("sensor"));
    assert_eq!(data, Some(calibration.as_slice()));

    println!("4. Увеличиваем счётчик запусков и обновляем имя датчика");
    nvs.set("boots", boots.unwrap_or(0) + 1)?;
    nvs.set_str("name", "sensor-02")?;
    let boots = nvs.get::<u32>("boots")?;
    let name = nvs.get_str("name", &mut name_buf)?;
    println!("   boots = {boots:?}, name = {name:?}");
    assert_eq!(boots, Some(2));
    assert_eq!(name, Some("sensor-02"));

    println!("5. Удаляем калибровку и проверяем ключ");
    let removed = nvs.remove("calibration")?;
    let len = nvs.get_bytes("calibration", &mut calibration_buf)?;
    println!("   remove вернул {removed}, get_bytes вернул {len:?}");
    assert!(removed);
    assert_eq!(len, None);

    println!("6. Очищаем хранилище");
    nvs.clear()?;
    let boots = nvs.get::<u32>("boots")?;
    let name = nvs.get_str("name", &mut name_buf)?;
    println!(
        "   boots = {boots:?}, name = {name:?}, свободных блоков — {}",
        nvs.available_blocks()?
    );
    assert_eq!(boots, None);
    assert_eq!(name, None);
    Ok(())
}
