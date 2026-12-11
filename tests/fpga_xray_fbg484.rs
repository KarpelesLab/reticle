//! The XC7A200T in its FBG484 package, against Project X-Ray's own files and
//! through the whole flow.
//!
//! `xc7a200t-fbg484` is the larger die for the board that carries an
//! XC7A100T-2FGG484I: UG475 (v1.15, Table 3-2, note 1) has the FGG484 and the
//! FBG484 "pin compatible", and Xilinx's two pinout files agree in every
//! column of all 484 balls (`docs/fpga-xray.md`, "The XC7A200T"). Its device
//! entry in `src/fpga/devices/xc7.dev` was generated from prjxray-db's
//! `artix7/xc7a200tfbg484-1/package_pins.csv`, which was at the pinned commit
//! all along and was only added to the fetch manifest on 9 December 2026.
//!
//! What these would catch: the device entry and the database drifting apart
//! (a ball, a bank, a clock-capable or `VREF` mark, the IDCODE or the counts);
//! the two packages' database files no longer agreeing ball for ball, which is
//! what the device entry being a copy of the FGG484's rests on; a build for the
//! die that does not write a bitstream, writes one whose set bits do not all
//! decode, or whose arcs are not the router's; and a stream that is not the
//! length Xilinx's UG470 (v1.10, Table 1-1) gives for the part, 77 845 216
//! bits. What they would not catch: a database row wrong in a way Xilinx's
//! pinout file would show, since that file is not in the repository (it was
//! read by a script once, as the FGG484's was), and anything about a real
//! part: none has been programmed by this flow.
//!
//! Every test that reads the database skips without it, saying why; a copy
//! fetched before the XC7A200T's files joined the manifest is completed by the
//! next `reticle fpga` or `reticle fetch prjxray-db`, and until then these
//! tests skip with that reason.

#![cfg(feature = "fpga")]

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
#[cfg(feature = "cli")]
use std::path::PathBuf;

use reticle::fpga::device::PinKind;
use reticle::fpga::xray::{SpeedGrade, XrayDatabase, XrayOptions};
use reticle::ir::memfile::FileProvider;

const DEVICE: &str = "xc7a200t-fbg484";
const PACKAGE_PINS: &str = "artix7/xc7a200tfbg484-1/package_pins.csv";
const FGG484_PINS: &str = "artix7/xc7a100tfgg484-1/package_pins.csv";

struct DiskFiles;

impl FileProvider for DiskFiles {
    fn read_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

/// The database root holding the XC7A200T's files, or `None` saying why not:
/// `RETICLE_CHIPDB`, then the pinned copy in the per-user cache.
fn chipdb() -> Option<String> {
    let probe = "artix7/xc7a200t/tilegrid.json";
    let root = match std::env::var("RETICLE_CHIPDB") {
        Ok(root) if !root.is_empty() => root,
        _ => {
            let var = |v| std::env::var(v).ok().filter(|s: &String| !s.is_empty());
            let Some(cache) = var("XDG_CACHE_HOME")
                .or_else(|| var("LOCALAPPDATA").filter(|_| cfg!(windows)))
                .map(|d| format!("{d}/reticle"))
                .or_else(|| var("HOME").map(|h| format!("{h}/.cache/reticle")))
            else {
                eprintln!("skipped: no home directory, so no cached Project X-Ray database");
                return None;
            };
            format!("{cache}/prjxray-db/0a0addedd73e7e4139d52a6d8db4258763e0f1f3")
        }
    };
    for wanted in [probe, PACKAGE_PINS, FGG484_PINS] {
        let path = format!("{root}/{wanted}");
        if !Path::new(&path).is_file() {
            eprintln!(
                "skipped: `{path}` is not there; run `reticle fetch prjxray-db` (a cache filled \
                 before the XC7A200T joined the manifest is completed by it), or set \
                 RETICLE_CHIPDB to a prjxray-db checkout"
            );
            return None;
        }
    }
    Some(root)
}

/// One row of `package_pins.csv`.
#[derive(Clone, Debug)]
struct Row {
    ball: String,
    bank: u32,
    site: String,
    function: String,
}

fn rows(root: &str, file: &str) -> Vec<Row> {
    let text = std::fs::read_to_string(format!("{root}/{file}")).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("pin,bank,site,tile,pin_function"));
    lines
        .map(|line| {
            let f: Vec<&str> = line.split(',').collect();
            assert_eq!(f.len(), 5, "{line}");
            Row {
                ball: f[0].to_owned(),
                bank: f[1].parse().unwrap(),
                site: f[2].to_owned(),
                function: f[4].to_owned(),
            }
        })
        .collect()
}

/// The device file needs no database: the XC7A200T's IDCODE and counts, and
/// the same 285 balls as the FGG484 XC7A100T with the same bank, kind and
/// `VREF` mark each, which is what "pin compatible" asks of the device file.
#[test]
fn the_fbg484_device_is_an_xc7a200t_with_the_fgg484s_pins() {
    let device = reticle::fpga::target(DEVICE).expect("the FBG484 part ships");
    assert_eq!(device.family, "xc7");
    assert_eq!(device.speed_grade, "2");
    assert_eq!(
        SpeedGrade::from_name(&device.speed_grade),
        Some(SpeedGrade::Two)
    );
    // UG470 (v1.10) Table 1-1: `X3636093`.
    assert_eq!(device.idcode, Some(0x0363_6093));
    // DS180: 33 650 slices, 740 DSP slices.
    assert_eq!(device.bel_named("LUT6").unwrap().count, Some(134_600));
    assert_eq!(device.bel_named("FDRE").unwrap().count, Some(269_200));

    let fgg484 = reticle::fpga::target("xc7a100t-fgg484").unwrap();
    assert_eq!(device.pins.len(), 285);
    let theirs: HashMap<&str, _> = fgg484.pins.iter().map(|p| (p.name.as_str(), p)).collect();
    for pin in &device.pins {
        let other = theirs
            .get(pin.name.as_str())
            .unwrap_or_else(|| panic!("{} is not an FGG484 ball", pin.name));
        assert_eq!(
            (&pin.bank, pin.kind, pin.vref),
            (&other.bank, other.kind, other.vref),
            "{}",
            pin.name
        );
    }
    let mut per_bank: BTreeMap<&str, usize> = BTreeMap::new();
    for pin in &device.pins {
        *per_bank.entry(pin.bank.as_deref().unwrap()).or_default() += 1;
    }
    assert_eq!(
        per_bank,
        BTreeMap::from([
            ("b13", 35),
            ("b14", 50),
            ("b15", 50),
            ("b16", 50),
            ("b34", 50),
            ("b35", 50),
        ])
    );
}

/// Every ball the device file lists is a user-I/O row of the database's file
/// with the same bank, `clock` exactly when the pad is clock-capable and
/// `vref` exactly when it can be its bank's reference, and the other way
/// round; and the database's two 484-ball files agree on every row's ball,
/// bank and pin function, the sites being the only difference.
#[test]
fn the_fbg484_pin_list_is_the_package_files_user_io() {
    let Some(root) = chipdb() else { return };
    let device = reticle::fpga::target(DEVICE).unwrap();
    let all = rows(&root, PACKAGE_PINS);
    let io: Vec<&Row> = all
        .iter()
        .filter(|r| r.function.starts_with("IO_"))
        .collect();
    assert_eq!(io.len(), 285);
    let listed: HashMap<&str, _> = device.pins.iter().map(|p| (p.name.as_str(), p)).collect();
    assert_eq!(listed.len(), device.pins.len(), "a ball listed twice");
    for row in &io {
        let pin = listed
            .get(row.ball.as_str())
            .unwrap_or_else(|| panic!("{} ({}) is not listed", row.ball, row.function));
        assert_eq!(pin.bank.as_deref(), Some(format!("b{}", row.bank).as_str()));
        let clock = row.function.contains("MRCC") || row.function.contains("SRCC");
        let kind = if clock { PinKind::Clock } else { PinKind::Io };
        assert_eq!(pin.kind, kind, "{}", row.function);
        assert_eq!(pin.vref, row.function.contains("VREF"), "{}", row.function);
    }

    let small = rows(&root, FGG484_PINS);
    assert_eq!(small.len(), all.len());
    let by_ball: HashMap<&str, &Row> = small.iter().map(|r| (r.ball.as_str(), r)).collect();
    let mut moved = 0;
    for row in &all {
        let other = by_ball
            .get(row.ball.as_str())
            .unwrap_or_else(|| panic!("{} is not in the FGG484 file", row.ball));
        assert_eq!(
            (row.bank, &row.function),
            (other.bank, &other.function),
            "{}",
            row.ball
        );
        moved += usize::from(row.site != other.site);
    }
    // A different die: the pads are elsewhere on it. Were they all in the
    // same place, this would be the 100T's file under another name.
    assert!(moved > 200, "{moved}");
}

/// The database opens for the device on the XC7A200T's own fabric and part,
/// and the part's IDCODE is the device file's.
#[test]
fn the_fbg484_opens_on_its_own_fabric() {
    let Some(root) = chipdb() else { return };
    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    assert_eq!(db.part_directory(), "xc7a200tfbg484-1");
    assert_eq!(db.fabric(), "xc7a200t");
    let part = db.part(&DiskFiles).unwrap();
    assert_eq!(
        Some(part.idcode),
        reticle::fpga::target(DEVICE).unwrap().idcode
    );
}

#[cfg(feature = "cli")]
fn testdata() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/fpga/xc7a200t")
}

/// A clocked counter with every pin in bank 16, which on this die is in the
/// fifth clock-region row, one the XC7A100T does not have: it places, routes
/// every signal, and writes a bitstream for `7a200tfbg484` whose every set bit
/// decodes back through the database with none unexplained, no frame's ECC
/// wrong and no tile without a segbits file, and whose arcs are exactly the
/// ones the router chose (the flow refuses to write one that are not, and says
/// so in the line asserted here). The stream is read back here too, through the
/// library and not the command line, and is UG470's length for the part.
///
/// Would catch: the flow not reaching the die (no device, no fabric, no
/// part), a tile of the larger die the decoder does not know, a frame layout
/// that is not the die's, and the header naming another part. Would not catch:
/// a bitstream that decodes and does the wrong thing on a part, which only a
/// part would show.
#[cfg(feature = "cli")]
#[test]
fn a_counter_in_the_rows_only_the_xc7a200t_has_builds_and_decodes() {
    use reticle::fpga::xc7;
    use std::process::Command;
    let Some(root) = chipdb() else { return };
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fbg484-counter");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bit = dir.join("counter.bit");
    let run = Command::new(env!("CARGO_BIN_EXE_reticle"))
        .args([
            "fpga",
            // Untimed, as written: docs/fpga.md, "Timing-driven by default".
            "--no-timing-driven",
            "--device",
            DEVICE,
            "--chipdb",
            &root,
            "--constraints",
        ])
        .arg(testdata().join("counter_bank16.rcf"))
        .arg("--output-dir")
        .arg(&dir)
        .arg("--bitstream")
        .arg(&bit)
        .arg(testdata().join("counter.v"))
        .output()
        .expect("the reticle binary runs");
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(run.status.success(), "{log}");
    assert!(
        log.contains("0 bit(s) unexplained, 0 tile(s) with no segbits file"),
        "{log}"
    );
    assert!(
        log.contains(
            "the interconnect arcs those bits select are exactly the ones the router chose"
        ),
        "{log}"
    );
    assert!(!log.contains("NOT FULLY ROUTED"), "{log}");

    let db = XrayDatabase::open(&DiskFiles, &root, DEVICE, &XrayOptions::new()).unwrap();
    let part = db.part(&DiskFiles).unwrap();
    let bytes = std::fs::read(&bit).unwrap();
    // UG470 (v1.10) Table 1-1: the XC7A200T's bitstream is 77 845 216 bits.
    assert_eq!(xc7::bit_payload(&bytes).unwrap().len() * 8, 77_845_216);
    let read = xc7::read_bit(&bytes).unwrap();
    assert_eq!(read.header.part, "7a200tfbg484");
    assert_eq!(read.idcode, Some(0x0363_6093));
    let frames = read.image(part.layout.clone()).unwrap();
    let decoded = db.decode(&DiskFiles, &frames).unwrap();
    assert_eq!(decoded.unexplained, 0, "{}", decoded.to_text());
    assert_eq!(decoded.ecc_faults, vec![]);
    assert!(decoded.tiles_with_no_segbits_file.is_empty());
    // The pads it set are on bank 16's tiles, in IOB rows 200 to 249.
    let pads: Vec<&String> = decoded
        .features
        .iter()
        .filter(|(tile, f)| tile.starts_with("LIOB33") && f.contains("LVCMOS33"))
        .map(|(tile, _)| tile)
        .collect();
    assert!(!pads.is_empty(), "{}", decoded.to_text());
    for tile in pads {
        let y: u32 = tile.rsplit_once('Y').unwrap().1.parse().unwrap();
        assert!((200..250).contains(&y), "{tile}");
    }
    eprintln!("{}", decoded.to_text().trim_end());
}
