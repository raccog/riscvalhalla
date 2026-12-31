//! With the controller and the card of the simulator, and with faults between the two.

use block::{BlockDevice, Error, Sector};
use riscvalhalla::{Device, SdCard, Spi};
use sd::{Card, Host, register};

/// The board, whose time goes on by a microsecond at each access.
struct Board {
    spi: Spi,
    time: usize,
    slept: usize,
    /// Counts the frames that come in. With those in `faults`, bits are wrong.
    frames: usize,
    faults: Vec<usize>,
    pulled_at: usize,
    /// From this frame on the card says that it is busy.
    busy_from: usize,
}

impl Host for Board {
    fn read(&mut self, register: usize) -> u32 {
        self.time += 1;
        let mut value = self.spi.read(register as u64, 4).unwrap() as u32;
        if register == register::RXDATA && value as i32 >= 0 {
            self.frames += 1;
            if self.faults.contains(&self.frames) {
                value ^= 0x10;
            }
            if self.frames >= self.busy_from {
                value = 0;
            }
            if self.frames == self.pulled_at {
                self.spi.take_card();
            }
        }
        value
    }

    fn write(&mut self, register: usize, value: u32) {
        self.time += 1;
        self.spi.write(register as u64, 4, value.into()).unwrap();
    }

    fn time(&mut self) -> usize {
        self.time
    }

    fn sleep(&mut self) {
        self.time += 1000;
        self.slept += 1;
    }
}

const SECTORS: u64 = 2048;

fn sector(number: u64) -> Sector {
    std::array::from_fn(|i| (i as u64 * 7 + number * 13 + (i as u64 >> 8)) as u8)
}

fn sectors(first: u64) -> [Sector; 8] {
    std::array::from_fn(|i| sector(first + i as u64))
}

fn slot(card: Option<SdCard>) -> Card<Board> {
    Card::new(Board {
        spi: Spi::new(card),
        time: 0,
        slept: 0,
        frames: 0,
        faults: Vec::new(),
        pulled_at: usize::MAX,
        busy_from: usize::MAX,
    })
}

fn card() -> Card<Board> {
    let bytes = (0..SECTORS).flat_map(sector).collect();
    let mut card = slot(Some(SdCard::in_memory(bytes)));
    assert_eq!(card.start(), Ok(()));
    card
}

#[test]
fn reads_and_writes() {
    let mut card = card();
    assert_eq!(card.capacity(), SECTORS);
    let mut data = [[0; 512]; 8];
    for at in [0, 1, 100, SECTORS - 8] {
        assert_eq!(card.read_all(at, &mut data), Ok(()));
        assert!(data == sectors(at), "{at}");
    }
    assert_eq!(card.write_all(SECTORS - 8, &sectors(3)), Ok(()));
    assert_eq!(card.write(0, &sector(9)), Ok(()));
    assert_eq!(card.flush(), Ok(()));
    assert_eq!(card.read_all(SECTORS - 8, &mut data), Ok(()));
    assert!(data == sectors(3));
    assert_eq!(card.read(0, &mut data[0]), Ok(()));
    assert!(data[0] == sector(9));
    assert_eq!(card.read(1, &mut data[0]), Ok(()));
    assert!(data[0] == sector(1), "that one is as it was");
    // That is no fault of the card.
    assert_eq!(
        card.read_all(SECTORS - 7, &mut data),
        Err(Error::OutOfBounds)
    );
    assert_eq!(card.write(u64::MAX, &data[0]), Err(Error::OutOfBounds));
    assert!(!card.is_lost());
    // It is there again after it was set up already.
    assert_eq!(card.start(), Ok(()));
    assert_eq!(card.read(1, &mut data[0]), Ok(()));
}

#[test]
fn an_empty_slot_is_noticed_soon() {
    let mut card = slot(None);
    assert_eq!(card.start(), Err(Error::NoDevice));
    assert!(card.host().time < 10_000);
    assert_eq!(card.read(0, &mut [0; 512]), Err(Error::NoDevice));
    assert_eq!(card.flush(), Err(Error::NoDevice));
}

/// At each byte that comes in while 2 sectors are read. Any one fault is to be got over.
#[test]
fn a_wrong_bit_is_read_again() {
    let mut good = card();
    let before = good.host().frames;
    let mut data = [[0; 512]; 2];
    good.read_all(5, &mut data).unwrap();
    let length = good.host().frames - before;
    assert!(length > 1024);
    // The bytes of a sector are all alike to this.
    for at in (1..80)
        .chain((80..length - 80).step_by(37))
        .chain(length - 80..=length)
    {
        let mut card = card();
        let first = card.host().frames;
        card.host().faults = vec![first + at];
        data = [[0; 512]; 2];
        assert_eq!(card.read_all(5, &mut data), Ok(()), "{at}");
        assert!(data == [sector(5), sector(6)], "{at}");
    }
}

#[test]
fn a_wrong_answer_to_a_write_repeats_it() {
    let mut good = card();
    let before = good.host().frames;
    good.write_all(5, &[sector(1), sector(2)]).unwrap();
    // Not the card's status, which it says only once. That a flush fails then is right.
    for at in 1..=good.host().frames - before {
        let mut card = card();
        let first = card.host().frames;
        card.host().faults = vec![first + at];
        assert_eq!(card.write_all(5, &[sector(1), sector(2)]), Ok(()), "{at}");
        assert_eq!(card.flush(), Ok(()), "{at}");
        let mut data = [[0; 512]; 4];
        assert_eq!(card.read_all(4, &mut data), Ok(()));
        assert!(data == [sector(4), sector(1), sector(2), sector(7)], "{at}");
    }
}

#[test]
fn what_stays_wrong_is_an_error() {
    let mut card = card();
    let first = card.host().frames;
    card.host().faults = (first + 200..first + 20_000).step_by(100).collect();
    let mut data = [[0; 512]; 8];
    assert_eq!(card.read_all(5, &mut data), Err(Error::Io));
    assert!(card.is_lost());
    let frames = card.host().frames;
    assert_eq!(card.read(5, &mut data[0]), Err(Error::NoDevice));
    assert_eq!(card.write(5, &data[0]), Err(Error::NoDevice));
    assert_eq!(card.host().frames, frames, "nothing was asked");
    card.host().faults.clear();
    assert_eq!(card.start(), Ok(()));
    assert_eq!(card.read_all(5, &mut data), Ok(()));
    assert!(data == sectors(5));
}

/// At many places, and within a second.
#[test]
fn a_card_that_is_pulled_out() {
    for at in (1..12_000).step_by(61) {
        let mut card = card();
        let (first, start) = (card.host().frames, card.host().time);
        card.host().pulled_at = first + at;
        let mut data = [[0; 512]; 8];
        let result = card
            .read_all(5, &mut data)
            .and_then(|()| card.write_all(20, &data))
            .and_then(|()| card.flush())
            .and_then(|()| card.read(5, &mut data[0]));
        if card.host().frames - first < at {
            assert_eq!(result, Ok(()));
            continue;
        }
        assert!(
            result.is_err() || card.read(5, &mut data[0]).is_err(),
            "{at}"
        );
        assert!(card.host().time - start < 1_000_000, "{at}");
        assert_eq!(card.start(), Err(Error::NoDevice));
    }
}

#[test]
fn a_card_that_stays_busy() {
    let mut card = card();
    let (first, start) = (card.host().frames, card.host().time);
    card.host().busy_from = first + 40;
    assert!(card.write(5, &sector(1)).is_err());
    let host = card.host();
    assert!(host.time - start < 5_000_000);
    assert!(host.slept > 500, "it has slept meanwhile");
}

#[test]
fn an_unreadable_sector_does_not_lose_the_card() {
    let mut card = card();
    card.host().spi.card_mut().unwrap().mark_unreadable(5);
    let mut data = [0; 512];
    assert_eq!(card.read(5, &mut data), Err(Error::Media));
    assert!(!card.is_lost(), "a single bad sector must not mark the card lost");
    // Other sectors still read, and flush still works (CMD13 status was cleared).
    assert_eq!(card.read(6, &mut data), Ok(()));
    assert_eq!(data, sector(6));
    assert_eq!(card.flush(), Ok(()));
    // Overwriting the bad sector heals it.
    assert_eq!(card.write(5, &sector(99)), Ok(()));
    assert_eq!(card.flush(), Ok(()));
    assert_eq!(card.read(5, &mut data), Ok(()));
    assert_eq!(data, sector(99));
}
