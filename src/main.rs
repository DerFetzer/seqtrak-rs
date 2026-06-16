use std::{
    ffi::CStr,
    sync::{Mutex, mpsc::Sender},
};

use color_eyre::eyre::{OptionExt, Result, eyre};
use env_logger::Env;
use log::{debug, info};
use midir::{MidiInput, MidiOutput};
use pretty_hex::PrettyHex;
use wmidi::{Channel, ControlFunction, MidiMessage, U7};

#[derive(Clone, Copy, Default)]
struct MidiState {
    bank_select_msb: Option<u8>,
    bank_select_lsb: Option<u8>,
}

static MIDI_STATE: Mutex<MidiState> = Mutex::new(MidiState {
    bank_select_msb: None,
    bank_select_lsb: None,
});

fn midi_in_callback(
    _timestamp: u64,
    data: &[u8],
    midi_out_tx: &Sender<MidiMessage<'static>>,
) -> Result<()> {
    let midi = MidiMessage::from_bytes(data).unwrap();
    match midi {
        MidiMessage::ActiveSensing | MidiMessage::TimingClock => {}
        MidiMessage::SysEx(data) => {
            let data = U7::data_to_bytes(data);
            if data.starts_with(&[0x43, 0x10, 0x7f, 0x1c, 0x0c]) {
                // Parameter change
                let address = &data[5..8];
                let data = &data[8..];
                debug!("Parameter change address {address:x?}");
                debug!("{:?}", data.hex_dump())
            } else if data.starts_with(&[0x43, 0x00, 0x7f, 0x1c]) {
                // Bulk dump
                let address = &data[7..10];
                let data = &data[11..];
                debug!("Bulk dump address: {address:x?}");
                debug!("{:?}", data.hex_dump());

                if address[0] == 0x31 && address[1] >> 4 == 0 && address[2] == 0 {
                    let mut sound_name = String::new();
                    let mut current_c_str: Option<&CStr> = None;
                    let mut data_offset = 0;

                    while current_c_str.is_none() || !current_c_str.unwrap().is_empty() {
                        current_c_str = Some(CStr::from_bytes_until_nul(&data[data_offset..])?);
                        sound_name.push_str(current_c_str.unwrap().to_str()?);
                        data_offset += current_c_str.unwrap().count_bytes() + 1;
                    }

                    info!("Received sound name: {sound_name}");
                }
            } else {
                debug!("Received SysEx: {data:x?}");
            }
        }
        MidiMessage::ProgramChange(channel, val) => {
            debug!(
                "Sound changed for channel {}({})",
                channel.number(),
                <U7 as Into<u8>>::into(val)
            );
            midi_out_tx.send(create_sound_dump_request(channel)?)?;
        }
        MidiMessage::ControlChange(_channel, control, value) => {
            if control == ControlFunction::BANK_SELECT {
                let mut state = MIDI_STATE.lock().unwrap();
                state.bank_select_msb = Some(value.into());
                state.bank_select_lsb = None;
            } else if control == ControlFunction::BANK_SELECT_LSB {
                let mut state = MIDI_STATE.lock().unwrap();
                state.bank_select_lsb = Some(value.into());
            }
        }
        m => {
            debug!("Received MIDI message: {m:?}");
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(Env::default().default_filter_or("info")).init();

    let (midi_out_tx, midi_out_rx) = std::sync::mpsc::channel();

    let mut midi_in = MidiInput::new("st midi in")?;
    midi_in.ignore(midir::Ignore::TimeAndActiveSense);

    let in_ports: Vec<_> = midi_in.ports().into_iter().map(|mp| mp.id()).collect();
    debug!("In ports: {in_ports:?}",);

    let st_in_port = midi_in
        .ports()
        .into_iter()
        .find(|mp| mp.id().contains("SEQTRAK"))
        .ok_or_eyre("Could not find seqtrak in port")?;

    let _st_in_conn = midi_in
        .connect(
            &st_in_port,
            "st midi in",
            move |_timestamp: u64, data: &[u8], _user_data| {
                let midi_out_tx = midi_out_tx.clone();
                if let Err(e) = midi_in_callback(_timestamp, data, &midi_out_tx) {
                    debug!("Could not handle midi packet: {e}");
                }
            },
            (),
        )
        .map_err(|e| eyre!(e.to_string()))?;

    let midi_out = MidiOutput::new("st midi out")?;

    let out_ports: Vec<_> = midi_out.ports().into_iter().map(|mp| mp.id()).collect();
    debug!("out ports: {out_ports:?}",);

    let st_out_port = midi_out
        .ports()
        .into_iter()
        .find(|mp| mp.id().contains("SEQTRAK"))
        .ok_or_eyre("Could not find seqtrak out port")?;

    let mut st_out_conn = midi_out
        .connect(&st_out_port, "st midi out")
        .map_err(|e| eyre!(e.to_string()))?;

    std::thread::spawn(move || {
        while let Ok(message) = midi_out_rx.recv() {
            debug!("Send midi message: {message:?}");
            if let Err(e) = st_out_conn.send(&message.to_vec()) {
                debug!("Could not sent message: {e}");
            }
        }
    })
    .join()
    .map_err(|_e| eyre!("Could not join thread"))?;

    // loop {
    // st_out_conn.send(&create_dump_request(Address::from_parts(0x11, 0x00, 0x00)?).to_vec())?;
    // st_out_conn.send(&create_dump_request(Address::from_parts(0x11, 0x02, 0x00)?).to_vec())?;
    // st_out_conn
    //     .send(&create_parameter_request(Address::from_parts(0x31, 0x00, 0x01)?).to_vec())?;
    // st_out_conn.send(&create_dump_request(Address::from_parts(0x11, 0x02, 0x00)?).to_vec())?;
    // std::thread::sleep(Duration::from_secs(5));
    // }

    Ok(())
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Address {
    high: U7,
    mid: U7,
    low: U7,
}

impl Address {
    pub fn from_parts(high: u8, mid: u8, low: u8) -> Result<Self> {
        Ok(Self {
            high: high.try_into()?,
            mid: mid.try_into()?,
            low: low.try_into()?,
        })
    }

    pub fn to_array(self) -> [U7; 3] {
        [self.high, self.mid, self.low]
    }

    pub fn to_bytes(self) -> [u8; 3] {
        [self.high.into(), self.mid.into(), self.low.into()]
    }
}

fn create_sound_dump_request(channel: Channel) -> Result<MidiMessage<'static>> {
    Ok(create_dump_request(Address::from_parts(
        0x11,
        0x02,
        channel.index(),
    )?))
}

fn create_dump_request(address: Address) -> MidiMessage<'static> {
    let address_bytes = address.to_bytes();
    MidiMessage::OwnedSysEx(
        U7::try_from_bytes(&[
            0x43,
            0x20,
            0x7f,
            0x1c,
            0x0c,
            address_bytes[0],
            address_bytes[1],
            address_bytes[2],
        ])
        .unwrap()
        .to_vec(),
    )
}

fn create_parameter_request(address: Address) -> MidiMessage<'static> {
    let address_bytes = address.to_bytes();
    MidiMessage::OwnedSysEx(
        U7::try_from_bytes(&[
            0x43,
            0x30,
            0x7f,
            0x1c,
            0x0c,
            address_bytes[0],
            address_bytes[1],
            address_bytes[2],
        ])
        .unwrap()
        .to_vec(),
    )
}
