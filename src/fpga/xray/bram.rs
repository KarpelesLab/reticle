//! Block RAM on a 7-series fabric: a `RAMB18E1` placed on one half of a
//! `BRAM_L` or `BRAM_R` tile, or a `RAMB36E1` on both, configured, and given
//! a value on every input the design leaves alone.
//!
//! # What reaches the frames, and from where
//!
//! | Piece | Where it comes from | Checked or quoted |
//! |---|---|---|
//! | which bit is `INIT_xx[n]` | `segbits_bram_l.block_ram.db`, prjxray fuzzer `026-bram-data` | quoted: the fuzzer gave Vivado random 256-bit `INIT_xx` values (`val & (1 << bit)`) and solved for the bits. The generic `ConfigEntry::Param` path carries it; no code here touches it. **Checked** since against Vivado's bitstreams of random contents, every bit, in `tests/fpga_xray_bram_vivado.rs`, and a `RAMB36E1`'s ([`ramb36_param_of`]) too |
//! | which half is `RAMB18_Y0` | prjxray `segmaker.py`'s `name_bram18` (even site `Y`) | quoted, and consistent with the contents bits' word positions; see `sites::block_ram_half` |
//! | the mode features ([`mode_features_in`], [`ramb36_features`]) | the legacy model: nextpnr-xilinx `fasm.cc`, `write_bram_half`, quoted. The Vivado model: Vivado's bitstreams of a cell named with each parameter | **checked**, `testdata/fpga/vivado/bram/`; nextpnr's order of `ZINIT` was not Vivado's, nor its `ZINV_REGCLK` |
//! | which tile wire is which site pin ([`bel_pins_in`], [`ramb36_pins`], [`write_enable_lanes`]) | the wire names of `ppips_bram_l.db` (`BRAM_FIFO18_ADDRARDADDR0`); for the legacy model nextpnr-xilinx `pack.cc`, quoted, and for the Vivado model Vivado's own report of the site pins each cell pin reaches | **checked** for the Vivado model, net by net |
//! | what an input nobody drives reads ([`TiePolicy`]) | `ppips_int_l.db`'s `default` lines: every `IMUX`, `BYP_ALT` and `FAN_ALT` reads `VCC_WIRE` unless a pip drives it | the database's statement; how it behaves on silicon is unverified. Vivado relies on it: an input it gives `<const1>` has no pip |
//!
//! Nothing here has run on a part.
//!
//! # Why every input gets a value
//!
//! An interconnect input nothing drives is **not** zero on this family: the
//! database says each `IMUX` defaults to `VCC_WIRE`. A `RAMB18E1` whose
//! design connects only a read port would therefore come up with `WEA`
//! high and `DIADI` all ones on its read port, and with `ENBWREN` and
//! `WEBWE` high on the port nobody connected — writing `0xFFFF` into the
//! memory on every clock edge. Mapping cannot see that, routing cannot see
//! it, and every bit of the result would decode. So every input the
//! design does not drive is tied to the value [`TiePolicy`] gives it,
//! after routing, in the tiles around the block: a zero is
//! `GND_WIRE -> GFAN<n> -> <the input's IMUX or CTRL>`, two pips in the
//! interconnect tile the input enters from, which is how prjxray's
//! database says a zero is made (`INT_L.GFAN0.GND_WIRE`); a one is the
//! input left alone, which is only accepted once the walk back from the
//! pin has reached a wire the database says defaults to `VCC_WIRE` and
//! nothing on the way is driven.
//!
//! # An address bit the width mode does not read cannot fail a build
//!
//! It used to, and that was a defect of a different shape from the one
//! above. A `RAMB18E1` in 18-bit mode takes its word address on
//! `ADDRARDADDR[13:4]` and `src/fpga/devices/xc7.dev` pads the four bits
//! below with zeros, so four address pins per port arrived here as
//! **netlist constants** — and this pass went looking for a ground path
//! for each of them.
//!
//! There is exactly one such path and it is contended. `segbits_int_l.db`
//! has two `GND_WIRE` pips in the whole tile, `INT_L.GFAN0.GND_WIRE` and
//! `INT_L.GFAN1.GND_WIRE`; every one of the 48 `IMUX_L<n>` has a pip from
//! one of those two fans and from exactly one of them, so a tile offers
//! **two** ground sources for 48 inputs — and `GFAN0` and `GFAN1` are
//! ordinary routing wires the router is free to spend on a signal. So
//! whether the hunt found a path depended on what the router had done
//! around that block, which depended on where the placer had put it.
//! `examples/basys3/ssd1306_console.v` did not build (a record of "nine
//! placement settings" was one placement: the 7-series writer ignored
//! `--place-*` until `3c91260`); `examples/basys3/selftest.v` built, then an
//! unrelated edit moved the placement and it did not, then another moved it
//! back and it did — and it builds today, which is what the same lottery
//! looks like from the lucky side. **A
//! flow that is meant to be deterministic should not succeed or fail at
//! tying an address bit to ground depending on where a block landed**, and
//! that non-determinism was the defect, more than any one failure.
//!
//! **The remedy is not a wider search and it is not a driver either.** The
//! search is not too narrow — the path exists for every input, and what
//! fails is contention — and a driver would be a lookup table and a route
//! for a bit the block does not read. The fix is to stop treating such a
//! bit as something that can fail: [`unused_address_bit`] works out from
//! the cell's own width parameters which address bits the mode leaves
//! unread, and gives them [`TiePolicy::Idle`], so they are tied to zero
//! when a fan is free and left at the interconnect's default when none is.
//!
//! A family that *does* read those bits is the opposite case and is not
//! handled here: an ECP5 `DP16KD` in 18-bit mode needs `AD[3:0] = 0011`,
//! `src/fpga/devices/ecp5.dev` says so with `pad 4'b0011`, and
//! [`techcells::drive_constant_data`](crate::fpga::techcells) gives those
//! bits a real driver before placement. The rule there is the device
//! file's statement and not a guess about what a block ignores.
//!
//! What is left for the hunt is the case neither covers: a pin the design
//! **does not connect at all**, which has no net to route and still needs
//! a value. Those are far fewer — one two-block design ties 27 and leaves
//! 5 idle — and when it fails for one of them it now says what is
//! contended and what to do about it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::error::Error;
use std::fmt;

use super::XrayFabric;
use super::lutram::LutRamModel;
use super::parse::{Ppip, PpipKind};
use crate::fpga::arch::{Arch, ConfigBit, NodeId, PipId, RoutingGraph};
use crate::fpga::bitstream::{Bitstream, param_bit};
use crate::fpga::place::{Netlist, Placement};
use crate::fpga::route::Routing;
use crate::ir::{AttrValue, Design, ModuleId};
use crate::logic::Bit;

/// Whether this module configures a cell of `primitive`: a `RAMB18E1` on
/// one half of a tile, or a `RAMB36E1` on both, which only
/// [`LutRamModel::Vivado`] has a bel for ([`ramb36_pins`]), and a `FIFO18E1`
/// or `FIFO36E1`, whose features [`super::fifo`] says.
fn is_block_ram(primitive: &str) -> bool {
    matches!(primitive, "RAMB18E1" | "RAMB36E1") || super::fifo::is_fifo(primitive)
}

/// A cell's parameters as its block RAM site's pins name them: for a FIFO,
/// `IS_<pin>_INVERTED` of a pin of the site is the FIFO's inverter of that pin
/// (`IS_RSTRAMARSTRAM_INVERTED` is `IS_RST_INVERTED`) and anything else the
/// cell's own; a block RAM's are its own.
fn site_params<'a>(
    primitive: &'a str,
    params: &'a dyn Fn(&str) -> Option<AttrValue>,
) -> impl Fn(&str) -> Option<AttrValue> + 'a {
    move |name: &str| {
        if !super::fifo::is_fifo(primitive) || !name.starts_with("IS_") {
            return params(name);
        }
        match super::fifo::check(primitive, params) {
            Ok(shape) => super::fifo::half_params(params, shape, false, name),
            Err(_) => params(name),
        }
    }
}

/// The wire prefix of one half of a block RAM tile: `RAMB18_Y0` is the
/// lower, `FIFO18E1`-typed site and its wires are `BRAM_FIFO18_*`;
/// `RAMB18_Y1` is the upper and its wires are `BRAM_RAMB18_*`. The
/// pairing is by the site *type* `tilegrid.json` gives each half
/// (`RAMB18_X0Y0` is `FIFO18E1`, `RAMB18_X0Y1` is `RAMB18E1`).
fn wire_prefix(tile_type: &str, prefix: &str) -> Option<&'static str> {
    if tile_type != "BRAM_L" && tile_type != "BRAM_R" {
        return None;
    }
    match prefix {
        "RAMB18_Y0" => Some("BRAM_FIFO18"),
        "RAMB18_Y1" => Some("BRAM_RAMB18"),
        _ => None,
    }
}

/// Whether a feature prefix is a site even though every feature under it
/// has two components.
///
/// The loader's rule for telling a site from a wire is that a site heads a
/// feature of three components or more (`SLICEL_X0.AFF.ZINI`). A block RAM
/// half breaks it: `segbits_bram_l.db` and its `.block_ram.db` spell every
/// `RAMB18_Y0` feature in two (`RAMB18_Y0.IN_USE`, `RAMB18_Y0.INIT_00[000]`),
/// so before this the two halves were read as wires, their 37 000
/// features as pips into nothing, and a `BRAM_L` tile got no bel at all —
/// which is the precise reason "a design with a `RAMB18E1` will not
/// route" in `docs/fpga-xray.md`. Named rather than inferred, because a
/// looser rule would misread interconnect wires.
///
/// `RAMB36` is the same shape and is deliberately not here: its seven
/// features configure the two halves as one 36 kbit block and are read by
/// name ([`ramb36_features`]), and the Vivado model's `RAMB36E1` bel is built
/// apart (`parse::bels_of`). Making it a site would change every legacy
/// fabric's graph, which a legacy build must not see; its features are left
/// out of the arcs instead (`NOT_ARCS`).
///
/// The XADC is here too, though not a block RAM: its features are this
/// flow's own (`xadc::derived_features`, `XADC.INIT_41[13]`), named in the
/// same two-part spelling so that the generic reader turns each register
/// bit into a parameter bit of the bel.
pub(super) fn is_two_part_site(head: &str) -> bool {
    matches!(head, "RAMB18_Y0" | "RAMB18_Y1" | "XADC")
}

/// The two ports of a `RAMB18E1` as `xc7.dev` declares them, in its
/// order: port 0 is `A` (`CLKARDCLK`, `ADDRARDADDR`, ...) and port 1 is
/// `B`. The netlist names a pin `p<port>_<role><bit>`, so these names are
/// tied to that file's `port` lines; `tests/fpga_xray_bram.rs` checks
/// every role this produces is one the device's netlist can ask for.
struct Side {
    clk: &'static str,
    en: &'static str,
    rst: &'static str,
    addr: &'static str,
    din: &'static str,
    dout: &'static str,
    dinp: &'static str,
    doutp: &'static str,
    regce: &'static str,
    rstreg: &'static str,
    addr_tie: &'static str,
}

const SIDES: [Side; 2] = [
    Side {
        clk: "CLKARDCLK",
        en: "ENARDEN",
        rst: "RSTRAMARSTRAM",
        addr: "ADDRARDADDR",
        din: "DIADI",
        dout: "DOADO",
        dinp: "DIPADIP",
        doutp: "DOPADOP",
        regce: "REGCEAREGCE",
        rstreg: "RSTREGARSTREG",
        addr_tie: "ADDRATIEHIGH",
    },
    Side {
        clk: "CLKBWRCLK",
        en: "ENBWREN",
        rst: "RSTRAMB",
        addr: "ADDRBWRADDR",
        din: "DIBDI",
        dout: "DOBDO",
        dinp: "DIPBDIP",
        doutp: "DOPBDOP",
        regce: "REGCEB",
        rstreg: "RSTREGB",
        addr_tie: "ADDRBTIEHIGH",
    },
];

/// Roles that no cell port maps to and that exist only so the input has
/// a node to tie: they start with this, which no `xc7.dev` role does.
const TIE_ONLY: &str = "tie_";

/// The pins of the `RAMB18E1` bel `prefix` in a tile of type `tile_type`,
/// as `(role, tile wire)`; empty for anything that is not a block RAM
/// half.
///
/// # The site pins
///
/// A tile wire `BRAM_FIFO18_<PIN>` is the site pin `<PIN>` of the lower
/// half, which is the convention every site-pin wire of the database
/// follows (`CLBLL_L_A1` is a slice's `A1`). The port-to-pin map is
/// nextpnr-xilinx's (`pack.cc`, `XC7Packer::pack_bram`): a port bit
/// `ADDRARDADDR[i]` is the site pin `ADDRARDADDR<i>`, and the two-bit
/// `WEA` is four site pins, `WEA[0]` on `WEA0` and `WEA1` and `WEA[1]` on
/// `WEA2` and `WEA3`. `WEBWE[3:0]` reach `WEBWE0..3`; the upper four are
/// tie-only, tied low as nextpnr ties them outside its 36-bit mode.
///
/// Note that `ADDRARDADDR0` of the lower half is fed from the tile wire
/// `BRAM_ADDRARDADDRL1`, not `...L0` — the tile wires count the 36 kbit
/// block's address bits, of which the half's bit 0 is the block's bit 1.
/// That is `ppips_bram_l.db`'s statement and nothing here depends on it:
/// the pin is named, the wiring behind it is the database's.
#[cfg(test)]
pub(super) fn bel_pins(tile_type: &str, prefix: &str) -> Vec<(String, String)> {
    bel_pins_in(tile_type, prefix, LutRamModel::Legacy)
}

/// [`bel_pins`] for a fabric whose block RAMs are `model`'s.
///
/// [`LutRamModel::Vivado`] names every write-enable site pin on its own,
/// `p0_we0` to `p0_we3` for `WEA0` to `WEA3` and `p1_we0` to `p1_we7` for
/// `WEBWE0` to `WEBWE7`, because which cell bit reaches which of them
/// depends on the cell's widths: [`write_enable_lanes`] says how, as Vivado
/// wired them, and [`XrayFabric::spread_block_ram_pins`] makes the
/// netlist say the same. It also names the output register's clock enable
/// and reset as the cell's own pins, `p0_regce` and `p0_rstreg`, which a
/// cell named with `DOA_REG` drives; the legacy names are tie-only.
pub(super) fn bel_pins_in(
    tile_type: &str,
    prefix: &str,
    model: LutRamModel,
) -> Vec<(String, String)> {
    let Some(wires) = wire_prefix(tile_type, prefix) else {
        return Vec::new();
    };
    let own = if model == LutRamModel::Vivado {
        ""
    } else {
        TIE_ONLY
    };
    let mut out = Vec::new();
    let mut pin = |role: String, site_pin: String| out.push((role, format!("{wires}_{site_pin}")));
    for (port, side) in SIDES.iter().enumerate() {
        let p = format!("p{port}_");
        pin(format!("{p}clk"), side.clk.to_owned());
        pin(format!("{p}en"), side.en.to_owned());
        pin(format!("{p}rst"), side.rst.to_owned());
        for i in 0..14 {
            pin(format!("{p}addr{i}"), format!("{}{i}", side.addr));
        }
        for i in 0..16 {
            pin(format!("{p}din{i}"), format!("{}{i}", side.din));
            pin(format!("{p}dout{i}"), format!("{}{i}", side.dout));
        }
        for i in 0..2 {
            pin(format!("{p}dinp{i}"), format!("{}{i}", side.dinp));
            pin(format!("{p}doutp{i}"), format!("{}{i}", side.doutp));
            pin(
                format!("{TIE_ONLY}{p}addrtie{i}"),
                format!("{}{i}", side.addr_tie),
            );
        }
        pin(format!("{own}{p}regce"), side.regce.to_owned());
        pin(format!("{own}{p}rstreg"), side.rstreg.to_owned());
    }
    if model == LutRamModel::Vivado {
        // The output registers' clocks, which a cell has no port for:
        // Vivado routes the port's clock to them with `DO<x>_REG` and a one
        // without (`b18_doreg`'s `CLKARDCLK` reaches `RDCLK` and `RDRCLK`).
        // See [`XrayFabric::spread_block_ram_pins`].
        pin("p0_regclk".to_owned(), "REGCLKARDRCLK".to_owned());
        pin("p1_regclk".to_owned(), "REGCLKB".to_owned());
        for i in 0..4 {
            pin(format!("p0_we{i}"), format!("WEA{i}"));
        }
        for i in 0..8 {
            pin(format!("p1_we{i}"), format!("WEBWE{i}"));
        }
        return out;
    }
    pin("p0_we0".to_owned(), "WEA0".to_owned());
    pin("p0_we0".to_owned(), "WEA1".to_owned());
    pin("p0_we1".to_owned(), "WEA2".to_owned());
    pin("p0_we1".to_owned(), "WEA3".to_owned());
    for i in 0..4 {
        pin(format!("p1_we{i}"), format!("WEBWE{i}"));
        pin(
            format!("{TIE_ONLY}p1_we{}", i + 4),
            format!("WEBWE{}", i + 4),
        );
    }
    out
}

/// The output roles: everything else a block RAM bel has is an input.
fn is_output(role: &str) -> bool {
    super::fifo::is_not_an_input(role)
        || role.contains("_dout")
        || role.ends_with("_dbiterr")
        || role.ends_with("_sbiterr")
        || role.contains("_eccparity")
        || role.contains("_rdaddrecc")
        || role.ends_with("_cascadeout")
}

/// The pins of the `RAMB36E1` bel of a `BRAM_L` or `BRAM_R` tile, as
/// `(role, tile wire)`, or `None` for another tile type.
///
/// **Vivado's**, read off its own cells (`testdata/fpga/vivado/bram/`'s
/// `b36_*`, `get_site_pins -of` each cell pin) and the site pins' wires off
/// the tile type's site description, which names each `BRAM_FIFO36_<pin>`:
///
/// - A word's even bits are the lower half's and its odd bits the upper's:
///   `DIADI[2k]` is `DIADIL<k>` and `DIADI[2k+1]` is `DIADIU<k>`, and so are
///   `DOADO`, the parity bits (`DIPADIP[2k]` is `DIPADIPL<k>`) and port B's.
/// - An address bit reaches both halves, `ADDRARDADDR[i]` on
///   `ADDRARDADDRL<i>` and `ADDRARDADDRU<i>`, except bit 15, which only the
///   lower half has and which only a cascade reads: Vivado ties it high.
/// - A clock, an enable, a reset and a clock enable reach both halves
///   (`CLKARDCLKL`, `CLKARDCLKU`), and so does each output register's
///   clock (`REGCLKARDRCLKL`, `REGCLKARDRCLKU`), which the cell has no port
///   for: [`XrayFabric::spread_block_ram_pins`].
/// - Each half has its own write enables, `p0_we0` to `p0_we3` the lower
///   half's `WEAL0` to `WEAL3` and `p0_we4` to `p0_we7` the upper's, and
///   `p1_we0` to `p1_we15` likewise over `WEBWEL0` to `WEBWEU7`;
///   [`write_enable_lanes`] says which cell bit each carries.
///
/// The tile wires behind them are the halves' own: `BRAM_FIFO36_DIADIL0`
/// and `BRAM_FIFO18_DIADI0` both hang off `BRAM_IMUX16_1`, in the
/// database's `tile_type_BRAM_L.json`. The error correction's pins are named
/// so that a design may connect them, though nothing here turns it on; the
/// cascade's, `CASCADEIN<x>` and `CASCADEOUT<x>`, are the site's own wires,
/// which reach no interconnect: a cascade's one route is the fixed pip from
/// a block's `CASCADEOUT<x>` to the `CASCADEIN<x>` of the block above.
pub(super) fn ramb36_pins(tile_type: &str) -> Option<Vec<(String, String)>> {
    if tile_type != "BRAM_L" && tile_type != "BRAM_R" {
        return None;
    }
    let mut out = Vec::new();
    let mut pin = |role: String, site_pin: String| {
        out.push((role, format!("BRAM_FIFO36_{site_pin}")));
    };
    let both = |name: &str| [format!("{name}L"), format!("{name}U")];
    for (port, side) in SIDES.iter().enumerate() {
        let p = format!("p{port}_");
        for (role, name) in [
            ("clk", side.clk),
            ("en", side.en),
            ("regce", side.regce),
            ("rstreg", side.rstreg),
        ] {
            for site_pin in both(name) {
                pin(format!("{p}{role}"), site_pin);
            }
        }
        // `RSTRAMARSTRAM`'s lower pin is spelled `...LRST`.
        let (low, high) = match port {
            0 => ("RSTRAMARSTRAMLRST", "RSTRAMARSTRAMU"),
            _ => ("RSTRAMBL", "RSTRAMBU"),
        };
        let regclk = if port == 0 {
            "REGCLKARDRCLK"
        } else {
            "REGCLKB"
        };
        for site_pin in both(regclk) {
            pin(format!("{p}regclk"), site_pin);
        }
        pin(format!("{p}rst"), low.to_owned());
        pin(format!("{p}rst"), high.to_owned());
        for i in 0..16 {
            pin(format!("{p}addr{i}"), format!("{}L{i}", side.addr));
            if i < 15 {
                pin(format!("{p}addr{i}"), format!("{}U{i}", side.addr));
            }
        }
        for j in 0..32 {
            let half = if j % 2 == 0 { 'L' } else { 'U' };
            pin(format!("{p}din{j}"), format!("{}{half}{}", side.din, j / 2));
            pin(
                format!("{p}dout{j}"),
                format!("{}{half}{}", side.dout, j / 2),
            );
        }
        for j in 0..4 {
            let half = if j % 2 == 0 { 'L' } else { 'U' };
            pin(
                format!("{p}dinp{j}"),
                format!("{}{half}{}", side.dinp, j / 2),
            );
            pin(
                format!("{p}doutp{j}"),
                format!("{}{half}{}", side.doutp, j / 2),
            );
        }
    }
    for i in 0..8 {
        let half = if i < 4 { 'L' } else { 'U' };
        pin(format!("p0_we{i}"), format!("WEA{half}{}", i % 4));
    }
    for i in 0..16 {
        let half = if i < 8 { 'L' } else { 'U' };
        pin(format!("p1_we{i}"), format!("WEBWE{half}{}", i % 8));
    }
    // The error correction's pins, on the site's own (Vivado's
    // `ramb36e1_probe`: `RDADDRECC[i]` on `RDCOUNT<i>`). Nothing here turns
    // the correction on, and these are pins a design may connect anyway.
    for name in ["DBITERR", "SBITERR", "INJECTDBITERR", "INJECTSBITERR"] {
        pin(format!("p0_{}", name.to_lowercase()), name.to_owned());
    }
    for i in 0..8 {
        pin(format!("p0_eccparity{i}"), format!("ECCPARITY{i}"));
    }
    for i in 0..9 {
        pin(format!("p0_rdaddrecc{i}"), format!("RDCOUNT{i}"));
    }
    // The cascade of two blocks as one of 65,536 bits (`RAM_EXTENSION_<x>`):
    // a block's `CASCADEOUT<x>` reaches the `CASCADEIN<x>` of the block five
    // rows above over a fixed pip (`BRAM_FIFO36_CASCADEOUTA_1` and
    // `tileconn.json`), and nothing else drives that pin, so the placer
    // holds the pair as dedicated wiring (`place::build_clusters`).
    for (port, side) in [("p0", 'A'), ("p1", 'B')] {
        pin(format!("{port}_cascadein"), format!("CASCADEIN{side}"));
        pin(format!("{port}_cascadeout"), format!("CASCADEOUT{side}"));
    }
    Some(out)
}

/// Which bit of a block RAM cell's write enable each of its site's write
/// enable pins carries, in the order of the Vivado model's roles
/// (`p0_we0`, `p0_we1`, ...): `Some(k)` for the cell's bit `k`, `None` for
/// a pin held low. `port` is 0 for `WEA` and 1 for `WEBWE`.
///
/// **Vivado's**, read off its cells in `testdata/fpga/vivado/bram/`
/// (`get_site_pins -of` each `WEA[k]`), for every width it was given:
///
/// | cell, port | width written | the site's pins |
/// |---|---|---|
/// | `RAMB18E1`, either, `TDP` | 18 | `WE*0`, `WE*1` bit 0; `WE*2`, `WE*3` bit 1 |
/// | `RAMB18E1`, either, `TDP` | 9 or less | all four bit 0 |
/// | `RAMB18E1`, B | any but `SDP` 36 | `WEBWE4` to `WEBWE7` low |
/// | `RAMB18E1`, B, `SDP` | 36 | `WEBWE<2k>`, `WEBWE<2k+1>` bit `k` |
/// | `RAMB18E1`, A, `SDP` | — | all low |
/// | `RAMB36E1`, either | 36 | `WE*L<k>`, `WE*U<k>` bit `k` |
/// | `RAMB36E1`, either | 18 | `L0`, `L2`, `U0`, `U2` bit 0; the odd ones bit 1 |
/// | `RAMB36E1`, either | 9 or less | all eight bit 0 |
/// | `RAMB36E1`, B | any but `SDP` 72 | `WEBWEL4` to `L7`, `U4` to `U7` low |
/// | `RAMB36E1`, B, `SDP` | 72 | `WEBWEL<k>`, `WEBWEU<k>` bit `k` |
///
/// The pins held low are the ones `docs/fpga-vivado-parity.md` found
/// Vivado grounding (`GNDTerm`) where Reticle had routed a signal through
/// them: in `TDP` nothing reads `WEBWE[7:4]`, on UG473's word, **quoted**,
/// and Vivado grounds them anyway.
pub fn write_enable_lanes(
    primitive: &str,
    port: usize,
    params: &dyn Fn(&str) -> Option<AttrValue>,
) -> Vec<Option<u32>> {
    let sdp = matches!(params("RAM_MODE"), Some(AttrValue::String(m)) if m == "SDP");
    let suffix = if port == 0 { 'A' } else { 'B' };
    let width = params(&format!("WRITE_WIDTH_{suffix}"))
        .and_then(|v| v.as_int())
        .unwrap_or(0);
    let wide36 = primitive == "RAMB36E1";
    let pins = match (wide36, port) {
        (false, 0) => 4,
        (false, _) => 8,
        (true, 0) => 8,
        (true, _) => 16,
    };
    // A port of width 0 writes nothing, and Vivado holds all its enables low
    // whatever the cell connects (`ramb18e1_probe` on its own placement, no
    // width given: `WEA0` to `WEA3` and `WEBWE0` to `WEBWE3` on `GND`, though
    // `WEA[0]` and `WEBWE[0]` are signals; 2026-11-20).
    if (sdp && port == 0) || width == 0 {
        return vec![None; pins];
    }
    let mut out = vec![None; pins];
    if wide36 {
        // The lower half's lanes, then the upper's alike.
        let half = pins / 2;
        let (lower, upper) = out.split_at_mut(half);
        let bytes = match width {
            36 => 4,
            18 => 2,
            _ => 1,
        };
        let used = if sdp && width == 72 { half } else { 4 };
        for (i, (low, high)) in lower
            .iter_mut()
            .zip(upper.iter_mut())
            .take(used)
            .enumerate()
        {
            let bit = if sdp && width == 72 { i } else { i % bytes };
            *low = Some(u32::try_from(bit).unwrap_or(0));
            *high = *low;
        }
        return out;
    }
    if sdp && width == 36 {
        for (i, lane) in out.iter_mut().enumerate() {
            *lane = Some(u32::try_from(i / 2).unwrap_or(0));
        }
        return out;
    }
    let bytes = if width == 18 { 2 } else { 1 };
    for (i, lane) in out.iter_mut().take(4).enumerate() {
        *lane = Some(u32::try_from(i * bytes / 4).unwrap_or(0));
    }
    out
}

/// What an input the netlist leaves unconnected is made to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TiePolicy {
    /// Tied to zero: a write enable, a reset, an enable (a port nobody
    /// connected is a port that is off), or an address bit.
    Zero,
    /// An input nothing reads: tied to zero when a ground path is free
    /// after the [`TiePolicy::Zero`] ties have had theirs, and otherwise
    /// left to whatever the fabric gives it. A data or parity input (its
    /// value is stored only under a write enable, and an unconnected write
    /// enable is tied to zero), and every input but the enable of a port
    /// whose enable is tied low.
    ///
    /// The first two-block design this was tried on found both reasons it
    /// is needed: a data input whose interconnect tile's two ground fans
    /// the router had already used, and the idle port's `WEBWE7`, whose
    /// wire `BYP_ALT6` the router had taken as a hop for another signal —
    /// so that pin *carries* that signal. On an idle port that is
    /// harmless; on a port in use it is refused.
    Idle,
    /// Left at the interconnect's default, which the database says is
    /// `VCC_WIRE`; checked rather than assumed. The `ADDR?TIEHIGH` pins,
    /// which nextpnr ties to its `VCC` net.
    One,
    /// Not tied at all: a clock nothing drives, and `REGCE`, which does
    /// nothing while `DOA_REG` and `DOB_REG` are 0.
    Leave,
    /// A clock pin tied to zero as Vivado ties a configuration primitive's
    /// (`super::config`): a `CLK_L` wire has no ground fan two hops back, so
    /// over a bounce, `GND_WIRE`, `GFAN<n>`, `FAN_ALT<k>`, `FAN_BOUNCE<k>`,
    /// when [`TiePolicy::Zero`]'s search finds nothing, and left as
    /// [`TiePolicy::Idle`] leaves an input when neither does.
    ClockZero,
    /// Tied to one through one programmable pip of the pin's own input mux,
    /// from an interconnect input that reads `VCC_WIRE` undriven, as Vivado
    /// ties a `BUFGCE`'s `I1` (`CLK_BUFG_BUFGCTRL<n>_I1.CLK_BUFG_IMUX<k>_<j>`,
    /// `super::bufg::wants`). Left, as [`TiePolicy::Idle`] leaves an input,
    /// when no such input is free.
    OneOverMux,
    /// A clock input behind its own input mux tied to zero as Vivado ties a
    /// clock manager's unused `CLKIN2` (`super::cmt::wants`): the mux's input
    /// from the interconnect (`CMT_*_CLK_IN2_INT`), and that grounded as
    /// [`TiePolicy::ClockZero`] grounds a clock pin, over a bounce. Left as
    /// [`TiePolicy::Idle`] leaves an input when that cannot be had.
    ClockZeroOverMux,
}

/// Whether `role` is an address bit the block's **width mode does not
/// read**, which makes it idle whatever the netlist put on it.
///
/// A `RAMB18E1` addresses its words through the top of `ADDRARDADDR` and
/// ignores the bits below, and how many it ignores is the width mode: a
/// port 18 bits wide uses `[13:4]`, 9 bits `[13:3]`, 4 bits `[13:2]`, 2
/// bits `[13:1]` and 1 bit all fourteen. The Xilinx library says so, and
/// `src/fpga/devices/xc7.dev` says the same thing from the other side with
/// its `addr N` clause, which is what makes the mapper pad those bits with
/// zeros in the first place.
///
/// **This is what stopped a contended ground fan failing a build.** Those
/// padding bits used to arrive here as netlist constants with
/// [`TiePolicy::Zero`], which hunts a free `GND_WIRE -> GFAN<n>` path; an
/// interconnect tile has two such fans for 48 inputs and the router
/// competes for both, so whether the hunt found one depended on where the
/// block landed. `examples/basys3/ssd1306_console.v` failed on `097a1d4`
/// on `p0_addr3` — recorded at the time as "all nine placement settings",
/// which were one placement, since the 7-series writer ignored `--place-*`
/// until `3c91260`;
/// `examples/basys3/selftest.v` is the one `docs/fpga-xray.md` records
/// building, then not, then building again as unrelated edits moved its
/// placement — and it happens to build at the default placement on
/// `097a1d4` today, which is what a lottery looks like from the lucky side.
/// A bit
/// the block does not read has no business failing anything, so it is
/// [`TiePolicy::Idle`] now: tied to zero when a fan is free and left to
/// the interconnect's own default when none is.
///
/// A family that *does* read those bits is the opposite case and is not
/// handled here at all: an ECP5 `DP16KD` in 18-bit mode needs
/// `AD[3:0] = 0011`, `src/fpga/devices/ecp5.dev` says so with `pad
/// 4'b0011`, and `techcells::drive_constant_data` gives them a real
/// driver before placement.
///
/// The widths are read off the cell's own parameters, and a port whose
/// width is missing or 0 is a port in use at the widest mode — which is
/// the conservative answer, because it claims the fewest unread bits.
fn unused_address_bit(role: &str, params: &dyn Fn(&str) -> Option<AttrValue>) -> bool {
    let Some((port, bit)) = role.split_once("_addr") else {
        return false;
    };
    let Ok(bit) = bit.parse::<u32>() else {
        return false;
    };
    let suffix = match port {
        "p0" => 'A',
        "p1" => 'B',
        _ => return false,
    };
    // The narrowest width either direction of this port is used at decides
    // how many low bits it reads: a port read at 18 bits and written at 9
    // reads `AD[13:3]`.
    let low = ["READ_WIDTH_", "WRITE_WIDTH_"]
        .into_iter()
        .filter_map(|name| params(&format!("{name}{suffix}")).and_then(|v| v.as_int()))
        .filter(|width| *width > 0)
        .map(address_low_bit)
        .min()
        .unwrap_or(0);
    bit < low
}

/// Whether `role` is a data input whose value nothing will ever see, which
/// makes it idle whatever the netlist put on it — the data-side twin of
/// [`unused_address_bit`]. Two cases, both read off the cell:
///
/// - **Above the port's write width.** A port written 9 bits wide stores
///   `DI[7:0]` and `DIP[0]`, 18 bits `DI[15:0]` and `DIP[1:0]`, and 4, 2
///   and 1 bits store that many of `DI` and no parity.
/// - **Stored but never read.** When all four widths are the same, bit `i`
///   written on either port comes back as `DO[i]` on either port and
///   nowhere else, so if neither port's `dout<i>` is routed (`read` holds
///   the `i` that are), what `din<i>` stores is never seen. This is the
///   case that failed: the mapper builds a 1024x8 memory in the 16-bit
///   mode with `DIBDI = {8'b0, data}`, and bits 8 to 15 are written and
///   never read.
///
/// Both are UG473's tables, **quoted**: nothing here has measured what a
/// one on an unread `DIBDI13` does — but whatever it does lands in a bit
/// no routed wire reads.
///
/// It is needed for the same reason the address rule was. Those bits
/// arrive as netlist zeros, a netlist zero was [`TiePolicy::Zero`], and a
/// zero tie hunts one of a tile's two ground fans — so whether
/// `examples/basys3/ssd1306_console.v` built depended on where its block
/// landed. It built at the default placement and failed at
/// `--place-effort 3` on `p1_din13`, which nobody saw until `--place-*`
/// reached the 7-series placer at all.
///
/// Mixed widths and a width that is missing, 0 or not one of the five
/// claim nothing beyond the first case, which is the conservative answer.
fn unused_data_bit(
    role: &str,
    params: &dyn Fn(&str) -> Option<AttrValue>,
    read: &HashSet<u32>,
) -> bool {
    let bare = role.strip_prefix(TIE_ONLY).unwrap_or(role);
    let Some((port, bit)) = bare.split_once("_din") else {
        return false;
    };
    let suffix = match port {
        "p0" => 'A',
        "p1" => 'B',
        _ => return false,
    };
    let width = |name: &str| params(name).and_then(|v| v.as_int());
    let (data, parity) = match width(&format!("WRITE_WIDTH_{suffix}")) {
        Some(18) => (16, 2),
        Some(9) => (8, 1),
        Some(4) => (4, 0),
        Some(2) => (2, 0),
        Some(1) => (1, 0),
        _ => return false,
    };
    if let Some(bit) = bit.strip_prefix('p') {
        return bit.parse::<u32>().is_ok_and(|bit| bit >= parity);
    }
    let Ok(bit) = bit.parse::<u32>() else {
        return false;
    };
    if bit >= data {
        return true;
    }
    let all = [
        "READ_WIDTH_A",
        "WRITE_WIDTH_A",
        "READ_WIDTH_B",
        "WRITE_WIDTH_B",
    ]
    .map(width);
    all.iter().all(|w| *w == all[0]) && !read.contains(&bit)
}

/// The lowest `ADDRARDADDR` bit a port of this width uses: 18 bits take
/// `[13:4]` and one bit takes all fourteen. A width
/// [`mode_features`] does not describe answers 0, which claims nothing.
fn address_low_bit(width: i64) -> u32 {
    match width {
        18 => 4,
        9 => 3,
        4 => 2,
        2 => 1,
        _ => 0,
    }
}

/// The policy for one input role of a block RAM bel (`p0_we0`, `tie_p1_regce`).
pub fn tie_policy(role: &str) -> TiePolicy {
    let bare = role.strip_prefix(TIE_ONLY).unwrap_or(role);
    let kind = bare.split_once('_').map_or(bare, |(_, k)| k);
    if kind.starts_with("addrtie") || kind == "addr15" || kind == "regclk" {
        // `ADDRARDADDR[15]` exists only on a `RAMB36E1` and only a cascade
        // reads it; Vivado ties it high, and refuses a block whose bit 15
        // is low outside a cascade. An output register's clock pin, which
        // only the Vivado model has, is a one when nothing clocks it, as
        // Vivado makes it: see `XrayFabric::spread_block_ram_pins`, which
        // gives a netlist the pin, and which a flow that skips it does
        // without.
        TiePolicy::One
    } else if kind == "clk" || kind == "regce" || kind.starts_with("inject") || kind == "cascadein"
    {
        // A `RAMB36E1`'s error injection, which only the correction reads:
        // Vivado leaves both pins unconnected on a block it infers
        // (`ib_1024x36`), and grounds them only when a design ties them.
        // A cascade's input, which only an `UPPER` block reads and which no
        // interconnect reaches: Vivado's netlist has `<const1>` on the
        // `LOWER` block's (`memarr/sdp_65536x1`), which is nothing to route.
        TiePolicy::Leave
    } else if kind.starts_with("din") {
        TiePolicy::Idle
    } else if role.starts_with(TIE_ONLY) && kind.starts_with("we") {
        // `WEBWE[7:4]`, the only tie-only write enables there are: a
        // `RAMB18E1` uses them for the upper bytes of its 36-bit
        // simple-dual-port mode and **not** in `TDP`, which is the only
        // mode `mode_features` describes and so the only one this flow
        // writes. nextpnr ties them low anyway, and so does this when a
        // ground fan is free; what `Idle` adds is that it will not fail a
        // build when one is not.
        //
        // That matters because they are the pins the router is most likely
        // to have walked through: it was `tie_p1_we4` on
        // `examples/basys3/ssd1306_console.v`, whose `FAN_ALT1` carried
        // another signal, so the pin could not be tied at all — and a pin
        // the mode does not read has no business failing a build. This is
        // the Xilinx library's statement (UG473: in TDP, `WEBWE[3:0]` is
        // used and `WEBWE[7:4]` is not) and nextpnr's own, **quoted**: no
        // instrument here has measured what a one on one of them does.
        //
        // That is the legacy model. The Vivado model has no tie-only write
        // enable: `WEBWE4` to `WEBWE7` are lanes of their own
        // ([`write_enable_lanes`]), held low in `TDP` as Vivado holds them,
        // with their wires closed to the router
        // ([`XrayFabric::block_ram_ground_fans`]), since a signal walked
        // through one is a signal on the pin, which Vivado's router refused
        // in Reticle's routes of `bram_fifo` and `lutram32`.
        TiePolicy::Idle
    } else {
        TiePolicy::Zero
    }
}

/// One input to make read something: the policy, the instance, the pin's
/// role, and the pin's node.
pub(super) type Want = (TiePolicy, String, String, NodeId);

/// An `IDDR`'s set or reset, which reads one unrouted — and an `ILOGIC`
/// has no feature that ignores it, where an `OLOGIC`'s `SRUSED` does — is
/// tied to zero here with the block RAMs' inputs, over the same ground
/// fans. NewAE's image does it (`INT_L.CTRL_L1.GFAN0`, `INT_L.GFAN0.GND_WIRE`
/// beside each of the Husky Plus's ADC inputs); left unrouted, every
/// `IDDR` of this flow was held set, and the ADC read `0xfff` whatever it
/// sent.
fn io_logic_wants(
    instance: &crate::fpga::place::Instance,
    site: &crate::fpga::arch::ArchSite,
    netlist: &Netlist,
    is_routed: &dyn Fn(usize) -> bool,
    wants: &mut Vec<Want>,
) {
    if matches!(
        instance.primitive.as_str(),
        "SRLC32E" | "SRL16E" | "SRLC16E"
    ) {
        // A shift register's address at a fixed value, and its enable tied
        // high: see `super::srl`. A one is left to read what it reads
        // undriven, with the wire claimed so that nothing else drives it, and a
        // zero comes over a ground fan, both as Vivado has them.
        for p in &instance.pins {
            let pin = &netlist.pins[*p];
            let want = match pin.constant {
                _ if pin.output || pin.signal.is_some() => continue,
                Some(Bit::One) => TiePolicy::One,
                Some(Bit::Zero) => TiePolicy::Zero,
                _ => continue,
            };
            if let Some(node) = site.pin(&pin.role) {
                wants.push((want, instance.name.clone(), pin.role.clone(), node));
            }
        }
        return;
    }
    if instance.primitive == super::regional::REGIONAL_BUFR {
        // Its `CLR` and `CE` have no inverter either, and an unrouted one reads
        // one: left so, every `BUFR` would be held clear. Vivado grounds a `CLR` it
        // leaves low and a `CE` tied low (`INT_L.BYP_ALT4.GFAN0`, `GFAN0.GND_WIRE`),
        // and leaves a tie high alone.
        for role in ["clr", "ce"] {
            let pin = instance
                .pins
                .iter()
                .map(|p| &netlist.pins[*p])
                .find(|p| p.role == role);
            let low = match pin {
                Some(p) => p.signal.is_none() && p.constant == Some(Bit::Zero),
                None => role == "clr",
            };
            if low && let Some(node) = site.pin(role) {
                wants.push((
                    TiePolicy::Zero,
                    instance.name.clone(),
                    role.to_owned(),
                    node,
                ));
            }
        }
        return;
    }
    if matches!(
        instance.primitive.as_str(),
        super::idelay::DELAY | super::idelay::CONTROLLER
    ) {
        super::idelay::wants(instance, site, netlist, wants);
        return;
    }
    if instance.primitive == super::dcireset::PRIMITIVE {
        super::dcireset::wants(instance, site, netlist, wants);
        return;
    }
    if super::lutram::is_lutram(&instance.kind) {
        super::lutram::wants(instance, site, netlist, wants);
        return;
    }
    let input = matches!(
        instance.primitive.as_str(),
        "IDDR" | "IDDR_2CLK" | "ISERDESE2"
    );
    let serialiser = matches!(instance.primitive.as_str(), "ISERDESE2" | "OSERDESE2");
    if !input && !serialiser && instance.primitive != "ODDR" {
        return;
    }
    let pins = |role: &str| {
        instance
            .pins
            .iter()
            .map(|p| &netlist.pins[*p])
            .filter(move |pin| pin.role == role)
            .collect::<Vec<_>>()
    };
    let routed = |role: &str| {
        pins(role)
            .iter()
            .any(|pin| pin.signal.is_some_and(is_routed))
    };
    let tied_one = |role: &str| {
        pins(role)
            .iter()
            .any(|pin| pin.signal.is_none() && pin.constant == Some(Bit::One))
    };
    let tied_zero = |role: &str| {
        let here = pins(role);
        !here.is_empty()
            && here
                .iter()
                .all(|pin| pin.signal.is_none() && pin.constant != Some(Bit::One))
    };
    let mut tie = |role: &str| {
        if let Some(node) = site.pin(role) {
            wants.push((
                TiePolicy::Zero,
                instance.name.clone(),
                role.to_owned(),
                node,
            ));
        }
    };
    // A set or reset tied high is left unrouted, which reads a one.
    if (input || serialiser) && !routed("sr") && !tied_one("sr") {
        tie("sr");
    }
    // A clock enable tied low, which Vivado grounds the same way
    // (`iddr_sweep`, `oddr_sweep`: the same site bits as one tied high).
    if tied_zero("ce") {
        tie("ce");
    }
    if !serialiser {
        return;
    }
    // A serialiser's other controls, as Vivado has them (`iserdes_pins`,
    // `oserdes_pins`, `oserdes_tristate`): each tied low is grounded, and each
    // unconnected is left to read a one, but for `BITSLIP` and an
    // `OSERDESE2`'s `RST` (above, with an `ISERDESE2`'s), which are grounded
    // unconnected too. A data or tristate input is its pin's inverter instead
    // (`iologic::oserdes_features`).
    for role in ["ce2", "dynclksel", "dynclkdivsel", "tce"] {
        if tied_zero(role) {
            tie(role);
        }
    }
    if input && !routed("bitslip") && !tied_one("bitslip") {
        tie("bitslip");
    }
}

/// The inverting pins of a `RAMB18E1` half, each of which has a
/// `ZINV_<pin>` feature: set means **not** inverted. nextpnr-xilinx sets it
/// for every one of them unless the cell's `IS_<pin>_INVERTED` is 1.
const INVERTIBLE: [&str; 10] = [
    "CLKARDCLK",
    "CLKBWRCLK",
    "ENARDEN",
    "ENBWREN",
    "REGCLKARDRCLK",
    "REGCLKB",
    "RSTRAMARSTRAM",
    "RSTRAMB",
    "RSTREGARSTREG",
    "RSTREGB",
];

/// The pins of a block RAM's site with an inverter that the Vivado model
/// holds low through it, and the roles of the netlist that reach them:
/// `p0_rst` is `RSTRAMARSTRAM`, `p1_en` is `ENBWREN`.
const INVERTED_LOW: [(&str, &str); 8] = [
    ("p0_rst", "RSTRAMARSTRAM"),
    ("p1_rst", "RSTRAMB"),
    ("p0_rstreg", "RSTREGARSTREG"),
    ("p1_rstreg", "RSTREGB"),
    ("p0_en", "ENARDEN"),
    ("p1_en", "ENBWREN"),
    ("p0_clk", "CLKARDCLK"),
    ("p1_clk", "CLKBWRCLK"),
];

/// The resets, enables and clocks of one block RAM that the Vivado model
/// holds low through their inverter, by site pin name: each one the netlist
/// leaves unconnected or ties to zero, unless the cell inverts it already.
/// None in the legacy model, which grounds them.
///
/// **Vivado's**: on every inferred block of `testdata/fpga/vivado/bram/`
/// the four resets are on its `<const0>` net, and its bitstream has them on
/// `CTRL0`, from `BYP_BOUNCE4`, which nothing drives and which reads
/// `VCC_WIRE`, with all four `ZINV_RST*` clear: a one, inverted. So does
/// this ([`tie`] makes a one through a pip when nothing behind the pin
/// defaults to one), which spends no ground fan on a reset. A port nothing
/// clocks or enables is the same to Vivado: given Reticle's netlist of
/// `ib_1024x32_bytes`, whose port B neither, it clears `ZINV_CLKBWRCLK` and
/// `ZINV_ENBWREN` and gives both pins a one (`CLK0.FAN_BOUNCE5`). What an
/// inverted one on a part reads is UG473's word and `ZINV`'s name, quoted.
fn held_by_inversion(
    model: LutRamModel,
    params: &dyn Fn(&str) -> Option<AttrValue>,
    instance: &crate::fpga::place::Instance,
    netlist: &Netlist,
) -> Vec<&'static str> {
    if model != LutRamModel::Vivado {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (role, pin) in INVERTED_LOW {
        let driven = instance.pins.iter().map(|p| &netlist.pins[*p]).any(|p| {
            p.role == role && (p.signal.is_some() || p.constant.is_some_and(|b| b != Bit::Zero))
        });
        let inverted = params(&format!("IS_{pin}_INVERTED"))
            .and_then(|v| v.as_int())
            .unwrap_or(0)
            == 1;
        if !driven && !inverted {
            out.push(pin);
        }
    }
    out
}

/// The mode features a `RAMB18E1` with these parameters turns on, without
/// the site prefix, as the legacy model writes them: [`mode_features_in`]
/// with [`LutRamModel::Legacy`].
///
/// # Errors
///
/// As [`mode_features_in`].
pub fn mode_features(params: &dyn Fn(&str) -> Option<AttrValue>) -> Result<Vec<String>, String> {
    mode_features_in(params, LutRamModel::Legacy, &[])
}

/// The mode features a `RAMB18E1` with these parameters turns on, without
/// the site prefix.
///
/// | Feature | When |
/// |---|---|
/// | `IN_USE` | always |
/// | `READ_WIDTH_A_<w>` and the three like it | the parameter is not 0; `w` is 1, 2, 4, 9 or 18 |
/// | `SDP_READ_WIDTH_36`, `SDP_WRITE_WIDTH_36` | `RAM_MODE` is `SDP` and the width 36: with `READ_WIDTH_B_18` for a read, `WRITE_WIDTH_A_18` and `WRITE_WIDTH_B_18` for a write |
/// | `DOA_REG`, `DOB_REG` | the parameter is 1 |
/// | `ZINV_<pin>` | `IS_<pin>_INVERTED` is not 1 and `held` does not name the pin; `REGCLK<x>` only beside its output register |
/// | `WRITE_MODE_A_READ_FIRST` / `_NO_CHANGE` | that mode; `WRITE_FIRST` is no bit, but in `SDP` is `NO_CHANGE` |
/// | `RSTREG_PRIORITY_<x>_REGCE` | that priority |
/// | `RDADDR_COLLISION_HWCONFIG_PERFORMANCE` | that |
/// | `ZINIT_A[17 - i]`, `ZINIT_B`, `ZSRVAL_A`, `ZSRVAL_B` | bit `i` of `INIT_A` (...) is **0** |
///
/// **Vivado's answers** (`testdata/fpga/vivado/bram/`, decoded from its
/// bitstreams of a cell named with each parameter): this was nextpnr-xilinx's
/// `write_bram_half`, quoted, and three things of it were not what Vivado
/// writes. `ZINIT_A[j]` is bit `17 - j` of `INIT_A`, the register's top bit
/// first, not bit `j`: invisible until a value is not all zeros, which no
/// inferred memory has. `ZINV_REGCLK<x>` is set only with its port's output
/// register. And `SDP` exists. The legacy model keeps nextpnr's `REGCLK` rule,
/// since it changes bits of every block RAM; the other two never did.
///
/// `held` names the resets the Vivado model holds low **through their
/// inverter**: a `VCC` on the pin and `ZINV` clear, as Vivado does for a
/// reset the design ties low. See `held_by_inversion`.
///
/// The contents are not here: they are ordinary indexed features and the
/// generic path carries them.
///
/// # Errors
///
/// A message for a mode this does not describe: `RAM_MODE` other than `TDP`
/// or `SDP`, a width that is not 0, 1, 2, 4, 9, 18 or (in `SDP`) 36, or a
/// write mode that is not one of the three.
pub fn mode_features_in(
    params: &dyn Fn(&str) -> Option<AttrValue>,
    model: LutRamModel,
    held: &[&str],
) -> Result<Vec<String>, String> {
    let mut out = vec!["IN_USE".to_owned()];
    let sdp = match params("RAM_MODE") {
        None => false,
        Some(AttrValue::String(mode)) if mode == "TDP" => false,
        Some(AttrValue::String(mode)) if mode == "SDP" => true,
        Some(AttrValue::String(mode)) => {
            return Err(format!(
                "`RAM_MODE` is \"{mode}\"; \"TDP\" and \"SDP\" are described for this fabric"
            ));
        }
        Some(_) => return Err("`RAM_MODE` is not a string".to_owned()),
    };
    let width = |name: &str| params(name).and_then(|v| v.as_int()).unwrap_or(0);
    for name in [
        "READ_WIDTH_A",
        "READ_WIDTH_B",
        "WRITE_WIDTH_A",
        "WRITE_WIDTH_B",
    ] {
        match width(name) {
            0 => {}
            1 | 2 | 4 | 9 | 18 => out.push(format!("{name}_{}", width(name))),
            36 if sdp && name == "READ_WIDTH_A" => {
                out.push("SDP_READ_WIDTH_36".to_owned());
                out.push("READ_WIDTH_B_18".to_owned());
            }
            36 if sdp && name == "WRITE_WIDTH_B" => {
                out.push("SDP_WRITE_WIDTH_36".to_owned());
                out.push("WRITE_WIDTH_A_18".to_owned());
                out.push("WRITE_WIDTH_B_18".to_owned());
            }
            other => {
                return Err(format!(
                    "`{name}` is {other}; the widths described are 1, 2, 4, 9, 18 and, read on \
                     port A or written on port B in SDP, 36"
                ));
            }
        }
    }
    let mut registered = [false; 2];
    for (at, name) in ["DOA_REG", "DOB_REG"].into_iter().enumerate() {
        if params(name).and_then(|v| v.as_int()).unwrap_or(0) == 1 {
            out.push(name.to_owned());
            registered[at] = true;
        }
    }
    for pin in INVERTIBLE {
        let inverted = params(&format!("IS_{pin}_INVERTED"))
            .and_then(|v| v.as_int())
            .unwrap_or(0);
        let register = match pin {
            "REGCLKARDRCLK" => Some(registered[0]),
            "REGCLKB" => Some(registered[1]),
            _ => None,
        };
        if (model == LutRamModel::Vivado && register == Some(false)) || held.contains(&pin) {
            continue;
        }
        if inverted != 1 {
            out.push(format!("ZINV_{pin}"));
        }
    }
    for name in ["WRITE_MODE_A", "WRITE_MODE_B"] {
        let mode = match params(name) {
            None => "WRITE_FIRST".to_owned(),
            Some(AttrValue::String(s)) => s,
            Some(_) => return Err(format!("`{name}` is not a string")),
        };
        match mode.as_str() {
            "WRITE_FIRST" if sdp => out.push(format!("{name}_NO_CHANGE")),
            "WRITE_FIRST" => {}
            "READ_FIRST" | "NO_CHANGE" => out.push(format!("{name}_{mode}")),
            other => return Err(format!("`{name}` is \"{other}\"")),
        }
    }
    for (name, feature) in [
        ("RSTREG_PRIORITY_A", "RSTREG_PRIORITY_A_REGCE"),
        ("RSTREG_PRIORITY_B", "RSTREG_PRIORITY_B_REGCE"),
    ] {
        match params(name) {
            Some(AttrValue::String(s)) if s == "REGCE" => out.push(feature.to_owned()),
            Some(AttrValue::String(s)) if s == "RSTREG" => {}
            None => {}
            Some(other) => return Err(format!("`{name}` is {other:?}")),
        }
    }
    match params("RDADDR_COLLISION_HWCONFIG") {
        Some(AttrValue::String(s)) if s == "PERFORMANCE" => {
            out.push("RDADDR_COLLISION_HWCONFIG_PERFORMANCE".to_owned());
        }
        Some(AttrValue::String(s)) if s == "DELAYED_WRITE" => {}
        None => {}
        Some(other) => return Err(format!("`RDADDR_COLLISION_HWCONFIG` is {other:?}")),
    }
    for (feature, param) in [
        ("ZINIT_A", "INIT_A"),
        ("ZINIT_B", "INIT_B"),
        ("ZSRVAL_A", "SRVAL_A"),
        ("ZSRVAL_B", "SRVAL_B"),
    ] {
        let value = params(param);
        for i in 0..18u32 {
            if !param_bit(value.as_ref(), i) {
                out.push(format!("{feature}[{}]", 17 - i));
            }
        }
    }
    Ok(out)
}

/// The features a `RAMB36E1` with these parameters turns on, each with its
/// prefix: `RAMB18_Y0.` and `RAMB18_Y1.` for the two halves it is, and
/// `RAMB36.` for its own.
///
/// **Vivado's answers**, decoded from its bitstreams of a cell named with
/// each parameter (`testdata/fpga/vivado/bram/`):
///
/// - Each half is a `RAMB18E1` half as wide: a port 36 wide is 18 on each, 18
///   is 9, 9 is 4, 4 is 2, and 2 and 1 are 1. A port 9 or 1 wide also sets
///   `RAMB36.BRAM36_<width>_1`.
/// - In `SDP`, 72 wide, each half is 36 wide in `SDP` with all four of its
///   widths 18.
/// - The rest is each half's, set alike on both: registers, inversions, write
///   modes, priorities.
/// - A word's even bits are the lower half's and its odd bits the upper's:
///   bit `2k` of `INIT_A` (36 bits, parity on top) is bit `k` of the lower
///   half's (18 bits), and bit `2k + 1` the upper half's. The contents are
///   the same: bit `2k` of the flat contents, `INIT_00` bit 0 first, is the
///   lower half's bit `k` (`ramb36_param_of`). Checked on `b36_srval`'s
///   four values and on `b36_w36`'s random contents, every bit.
///
/// `held` is as [`mode_features_in`]'s, for both halves.
///
/// # Errors
///
/// As [`mode_features_in`], and for a width a `RAMB36E1` does not have.
pub fn ramb36_features(
    params: &dyn Fn(&str) -> Option<AttrValue>,
    model: LutRamModel,
    held: &[&str],
) -> Result<Vec<String>, String> {
    let sdp = matches!(params("RAM_MODE"), Some(AttrValue::String(m)) if m == "SDP");
    let mut own = Vec::new();
    let mut half: BTreeMap<String, AttrValue> = BTreeMap::new();
    for name in [
        "READ_WIDTH_A",
        "READ_WIDTH_B",
        "WRITE_WIDTH_A",
        "WRITE_WIDTH_B",
    ] {
        let width = params(name).and_then(|v| v.as_int()).unwrap_or(0);
        let narrow = match width {
            0 => 0,
            72 if sdp && (name == "READ_WIDTH_A" || name == "WRITE_WIDTH_B") => 36,
            36 => 18,
            18 => 9,
            9 => 4,
            4 => 2,
            2 | 1 => 1,
            other => return Err(format!("`{name}` is {other} for a RAMB36E1")),
        };
        if matches!(width, 9 | 1) {
            own.push(format!("RAMB36.BRAM36_{name}_1"));
        }
        if narrow != 0 {
            half.insert(name.to_owned(), AttrValue::Int(narrow));
        }
    }
    own.extend(ramb36_extension(params)?);
    // A word's bits alternate between the halves.
    let split = |name: &str, lower: bool| -> Option<AttrValue> {
        let value = params(name)?;
        let mut bits = Vec::with_capacity(18);
        for k in 0..18u32 {
            let at = if lower { 2 * k } else { 2 * k + 1 };
            bits.push(if param_bit(Some(&value), at) {
                crate::logic::Bit::One
            } else {
                crate::logic::Bit::Zero
            });
        }
        Some(AttrValue::Const(crate::ir::Const::from_bits(&bits)))
    };
    let mut out = own;
    for (prefix, lower) in [("RAMB18_Y0", true), ("RAMB18_Y1", false)] {
        let one = |name: &str| -> Option<AttrValue> {
            if let Some(v) = half.get(name) {
                return Some(v.clone());
            }
            if matches!(name, "INIT_A" | "INIT_B" | "SRVAL_A" | "SRVAL_B") {
                return split(name, lower);
            }
            if name.starts_with("READ_WIDTH") || name.starts_with("WRITE_WIDTH") {
                return None;
            }
            params(name)
        };
        for feature in mode_features_in(&one, model, held)? {
            out.push(format!("{prefix}.{feature}"));
        }
        // Read 72 wide, each half is read 36 wide in `SDP`, and Vivado sets
        // its port A's 18 beside it, which a `RAMB18E1` read 36 wide does
        // not have (`b36_sdp72` against `b18_sdp36`).
        if sdp && params("READ_WIDTH_A").and_then(|v| v.as_int()) == Some(72) {
            out.push(format!("{prefix}.READ_WIDTH_A_18"));
        }
    }
    Ok(out)
}

/// The features of a `RAMB36E1`'s cascade: `RAMB36.RAM_EXTENSION_<x>_LOWER`
/// for a port whose `RAM_EXTENSION_<x>` is `LOWER`, and nothing for `UPPER`
/// or `NONE`, which the database has as one feature,
/// `RAM_EXTENSION_<x>_NONE_OR_UPPER`, the bit clear.
///
/// **Vivado's**, decoded from its bitstreams: `bram/b36_cascade` and
/// `memarr/sdp_65536x1` each set `RAM_EXTENSION_A_LOWER` and `_B_LOWER` in
/// the lower block's tile and no cascade feature in the upper's; a single port
/// (`memarr/bw_sp_rf_65536x16_b8`) sets port A's alone. Vivado's model of the
/// cell refuses a cascaded port not 1 bit wide both ways (`RAMB36E1.v`'s
/// "has to be set to 1"), and so does this.
///
/// # Errors
///
/// A value other than the three, or a cascaded port of another width.
fn ramb36_extension(params: &dyn Fn(&str) -> Option<AttrValue>) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for side in ['A', 'B'] {
        let key = format!("RAM_EXTENSION_{side}");
        let value = match params(&key) {
            None => continue,
            Some(AttrValue::String(text)) => text.to_ascii_uppercase(),
            Some(other) => return Err(format!("`{key}` is {other:?}")),
        };
        match value.as_str() {
            "NONE" => continue,
            "LOWER" | "UPPER" => {}
            other => return Err(format!("`{key}` is `{other}`, not NONE, LOWER or UPPER")),
        }
        for width in ["READ_WIDTH_", "WRITE_WIDTH_"] {
            let name = format!("{width}{side}");
            let got = params(&name).and_then(|v| v.as_int()).unwrap_or(0);
            if got != 1 {
                return Err(format!(
                    "`{key}` is `{value}`, which a port {got} bits wide (`{name}`) cannot be: \
                     a cascade is one bit wide"
                ));
            }
        }
        if value == "LOWER" {
            out.push(format!("RAMB36.RAM_EXTENSION_{side}_LOWER"));
        }
    }
    Ok(out)
}

/// The bel name of a tile's `RAMB36E1`, and the kind of site it is.
pub(super) const RAMB36_BEL: &str = "RAMB36";
/// See [`RAMB36_BEL`]: not `bram`, so that a `RAMB18E1` is never put on it.
pub(super) const RAMB36_KIND: &str = "bram36";

/// The `RAMB36E1` parameter bit a half's contents bit is: bit `k` of a
/// half's flat contents is bit `2k` of the whole's for the lower half and
/// `2k + 1` for the upper (see [`ramb36_features`]). `half` is the feature prefix (`RAMB18_Y1`), `name`
/// and `index` the half's parameter bit (`INIT_3F`, 255). `None` for
/// anything that is not contents.
pub(super) fn ramb36_param_of(half: &str, name: &str, index: u32) -> Option<(String, u32)> {
    let odd = match half {
        "RAMB18_Y0" => 0,
        "RAMB18_Y1" => 1,
        _ => return None,
    };
    let (kind, row) = if let Some(row) = name.strip_prefix("INITP_") {
        ("INITP_", row)
    } else {
        ("INIT_", name.strip_prefix("INIT_")?)
    };
    if row.len() != 2 {
        return None;
    }
    let row = u32::from_str_radix(row, 16).ok()?;
    let flat = 2 * (row * 256 + index) + odd;
    Some((format!("{kind}{:02X}", flat / 256), flat % 256))
}

/// What [`XrayFabric::configure_block_rams`] needs from the database,
/// read once at load.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockRamTables {
    /// Tile type to feature name (`RAMB18_Y0.IN_USE`) to the bits that
    /// must be one, for every block RAM feature that is not contents.
    pub features: BTreeMap<String, BTreeMap<String, Vec<ConfigBit>>>,
    /// Tile type to the wires its `ppips` file says read `VCC_WIRE` when
    /// nothing drives them.
    pub vcc_defaults: BTreeMap<String, BTreeSet<String>>,
    /// Whose block RAMs: Vivado's features and ties, or the legacy ones.
    /// See [`mode_features_in`] and [`XrayFabric::configure_block_rams`].
    pub model: LutRamModel,
}

impl BlockRamTables {
    /// Gathers the tables from every tile type's features and pseudo-pips.
    pub(super) fn new(
        features: &HashMap<String, super::FeatureSet>,
        fixed: &HashMap<String, Vec<Ppip>>,
    ) -> BlockRamTables {
        let mut out = BlockRamTables::default();
        for (tile_type, set) in features {
            // A `DSP48E1`'s features are looked up the same way.
            if wire_prefix(tile_type, "RAMB18_Y0").is_none() && !super::dsp::is_dsp_tile(tile_type)
            {
                continue;
            }
            let mut map = BTreeMap::new();
            for feature in set.features() {
                let contents = feature.name.contains(".INIT_") || feature.name.contains(".INITP_");
                if contents {
                    continue;
                }
                map.insert(feature.name.clone(), feature.ones.clone());
            }
            out.features.insert(tile_type.clone(), map);
        }
        for (tile_type, ppips) in fixed {
            let wires: BTreeSet<String> = ppips
                .iter()
                .filter(|p| p.kind == PpipKind::Default && p.from == "VCC_WIRE")
                .map(|p| p.to.clone())
                .collect();
            if !wires.is_empty() {
                out.vcc_defaults.insert(tile_type.clone(), wires);
            }
        }
        out
    }
}

/// The wires [`XrayFabric::block_ram_ground_fans`] closes to the router
/// for the ties made after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TieWires {
    /// Ground fans and a shift register's constant enable: closed to every
    /// signal but a clock, which pays a base cost of a million for one, as
    /// every 7-series build has had them.
    pub fans: Vec<NodeId>,
    /// The Vivado model's tied wires: closed to every signal, a clock's
    /// too, and left out of what a delay costs. Empty with
    /// `--memories legacy`.
    pub held: Vec<NodeId>,
}

/// A slice: its tile and its bel's prefix (`SLICEL_0`).
type SliceKey<'a> = ((u32, u32), &'a str);

impl TieWires {
    /// Closes these wires in a route's options over `nodes` nodes: each
    /// fan a [`RouteOptions::network`](crate::fpga::route::RouteOptions::network)
    /// node of base cost a million, and each held wire
    /// [`RouteOptions::closed`](crate::fpga::route::RouteOptions::closed),
    /// with its base left alone. A vector is grown to `nodes` only when
    /// something is put in it, so that a design with neither routes with
    /// the options it had before. A wire that is both is held.
    pub fn close(
        &self,
        nodes: usize,
        node_base: &mut Vec<f32>,
        network: &mut Vec<bool>,
        closed: &mut Vec<bool>,
    ) {
        if !self.held.is_empty() {
            closed.resize(nodes, false);
            for wire in &self.held {
                closed[*wire as usize] = true;
            }
        }
        if !self.fans.is_empty() {
            node_base.resize(nodes, 1.0);
            network.resize(nodes, false);
            for fan in &self.fans {
                if closed.get(*fan as usize) != Some(&true) {
                    network[*fan as usize] = true;
                    node_base[*fan as usize] = 1.0e6;
                }
            }
        }
    }
}

/// The wires every constant pin of a placed design is given, decided before
/// anything is routed ([`XrayFabric::plan_ties`]).
///
/// A constant on a pin of the fabric is not free: a zero is a ground fan of
/// the pin's interconnect tile and the pips from it, or an empty slice's
/// table and the way from that; a one is the pin's wires left undriven, which
/// then nothing else may drive. Until 2026-12-12 those were chosen after the
/// route, from what the route had left, and what it had left was sometimes
/// nothing: a build of hours stopped at its bitstream, on some seeds. The
/// fans a tie would want were kept from ordinary signals beforehand, but not
/// from a signal on the clock network, which has no other way to a slice's
/// control pins.
///
/// Chosen before the route, a tie has every wire to choose from, and the
/// router is given what it chose as taken ([`TiePlan::close`]), from its
/// first pass and for every signal: where a tie and a signal want one fan
/// the tie has it, because the signal has other ways and the tie has none.
/// A placement whose constants cannot all be given wires is refused then,
/// before it is routed. After the route there is nothing left to decide, and
/// [`XrayFabric::configure_block_rams`] only checks that the plan held.
///
/// The ties are not nets the router negotiates over, with a constant for a
/// source. A fan serves every zero of its tile at once and a tie's wires are
/// one or two pips long, fixed by the pin: there is no congestion among ties
/// for a negotiation to resolve, only between a tie and a signal, and that
/// one the tie must win.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TiePlan {
    /// The pips the ties switch on, in the order they were made.
    pub pips: Vec<PipId>,
    /// The wires held at zero, sorted.
    pub zero: Vec<NodeId>,
    /// The wires left undriven for a one, sorted.
    pub one: Vec<NodeId>,
    /// Each constant pin's policy, cell, role and wire, in the order tied.
    pub(super) wants: Vec<Want>,
    /// The counts, as [`XrayFabric::configure_block_rams`] reports them.
    pub report: BlockRamReport,
}

impl TiePlan {
    /// Every wire of the plan.
    pub fn nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.zero.iter().chain(&self.one).copied()
    }

    /// Closes the plan's wires in a route's options over `nodes` nodes
    /// ([`RouteOptions::closed`](crate::fpga::route::RouteOptions::closed)):
    /// to every signal, a clock's too. Nothing is grown for a plan with no
    /// wire.
    pub fn close(&self, nodes: usize, closed: &mut Vec<bool>) {
        if self.zero.is_empty() && self.one.is_empty() {
            return;
        }
        closed.resize(nodes, false);
        for node in self.nodes() {
            closed[node as usize] = true;
        }
    }
}

/// What configuring the block RAMs did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockRamReport {
    /// `RAMB18E1` instances configured.
    pub rams: usize,
    /// Mode features turned on over all of them.
    pub features: usize,
    /// Inputs tied to zero through `GND_WIRE`.
    pub zeros: usize,
    /// Inputs checked to read the interconnect's `VCC_WIRE` default.
    pub ones: usize,
    /// Inputs nothing reads that were left untied, because no ground
    /// path was free or a routed signal passes their wire; see
    /// [`TiePolicy::Idle`].
    pub idle_left: usize,
    /// The pips the zero ties switched on, which a decoding of the
    /// bitstream finds beside the router's.
    pub tie_pips: Vec<PipId>,
    /// `DSP48E1` instances configured, whose constants go through the same
    /// ties; see `super::dsp`.
    pub dsps: usize,
    /// Features turned on over all of those.
    pub dsp_features: usize,
    /// `CARRY4` generates tied to zero on their lane's bypass input
    /// ([`super::tie_bypass_generates`]), over the ground fans as a block
    /// RAM's zeros are.
    pub bypass_zeros: usize,
    /// `CARRY4` generates left at the bypass input's `VCC_WIRE` default.
    pub bypass_ones: usize,
    /// Distributed RAM address and data wires tied to zero over a ground fan
    /// (`xray::lutram::wants`), and left at the interconnect's `VCC_WIRE`
    /// default for a one; counted apart from the block RAMs' and the DSPs'.
    pub lutram_ties: (usize, usize),
    /// Flip-flops whose data is a constant, tied on their lane's bypass input
    /// (`xray::ffdata`): to zero over a ground fan, and left at the input's
    /// `VCC_WIRE` default for a one.
    pub flip_flop_ties: (usize, usize),
    /// Of the bypass inputs tied to zero ([`BlockRamReport::bypass_zeros`],
    /// [`BlockRamReport::flip_flop_ties`]), those whose ground fan carried a
    /// signal and that take their zero from an empty slice's lookup table
    /// instead (`tie_zero_from_table`).
    pub table_zeros: usize,
}

impl BlockRamReport {
    /// One line, or nothing when the design has no block RAM, and one for
    /// the carry generates tied on a bypass input when there are any.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        if self.bypass_zeros + self.bypass_ones > 0 {
            out = format!(
                "note: {} carry generate(s) tied to zero on their lane's bypass input, {} left \
                 at its VCC default\n",
                self.bypass_zeros, self.bypass_ones
            );
        }
        if self.flip_flop_ties != (0, 0) {
            out += &format!(
                "note: {} flip-flop data input(s) tied to zero on their lane's bypass input, {} \
                 left at its VCC default\n",
                self.flip_flop_ties.0, self.flip_flop_ties.1
            );
        }
        if self.table_zeros > 0 {
            out += &format!(
                "note: {} of the bypass inputs tied to zero take it from an empty slice's lookup \
                 table, their tile's ground fan carrying a signal\n",
                self.table_zeros
            );
        }
        if self.lutram_ties != (0, 0) {
            out += &format!(
                "note: {} distributed RAM input(s) tied to zero over a ground fan, {} left at \
                 the interconnect's VCC default\n",
                self.lutram_ties.0, self.lutram_ties.1
            );
        }
        if self.rams == 0 {
            return out;
        }
        out + &format!(
            "note: {} block RAM(s) configured with {} mode feature(s); {} input(s) tied to zero \
             over {} pip(s), {} left at the interconnect's VCC default, {} idle input(s) \
             left untied\n",
            self.rams,
            self.features,
            self.zeros,
            self.tie_pips.len(),
            self.ones,
            self.idle_left,
        )
    }
}

/// Whether a pip of a `BRAM_L` / `BRAM_R` tile reads one of the address
/// cascade inputs (`BRAM_CASCINBOT_*`, `BRAM_CASCINTOP_*`), which the
/// loader leaves out of the graph.
///
/// # Why
///
/// The cascade carries a 36 kbit block's address from one tile to the
/// next, for the cascaded 64 kbit mode. To a router it is also just a
/// wire, and the first build of `examples/basys3/bram_rom.v` used it as
/// one: four of the eight address bits travelled up through the address
/// buses of the four *unused* block RAMs below the one placed, switching
/// on `ADDRARDADDRU<n> <- CASCINBOT` in each and needing nextpnr's
/// `CASCOUT_ARD_ACTIVE` in every tile it left. Every bit of that decoded
/// and the arcs matched — it was a legal reading of the database — but it
/// is a path neither Vivado nor nextpnr takes for a lone block, it runs
/// through four sites this flow does not otherwise configure, and nothing
/// says the cascade's output is driven when its block is not in a
/// cascaded mode. Nothing here places a cascaded pair, so the path is
/// removed rather than taken on trust.
pub(super) fn is_cascade_input(tile_type: &str, from: &str) -> bool {
    wire_prefix(tile_type, "RAMB18_Y0").is_some()
        && (from.starts_with("BRAM_CASCINBOT_") || from.starts_with("BRAM_CASCINTOP_"))
}

/// Why a block RAM or a `DSP48E1` could not be configured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockRamError {
    /// The instance.
    pub instance: String,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for BlockRamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cell `{}`: {}", self.instance, self.message)
    }
}

impl Error for BlockRamError {}

/// The constant drivers built so far, shared between the inputs that
/// want the same value.
#[derive(Default)]
struct Ties {
    /// Nodes held at zero by a tie.
    zero: HashSet<NodeId>,
    /// Nodes left at the `VCC_WIRE` default.
    one: HashSet<NodeId>,
    /// The pips switched on, in order.
    pips: Vec<PipId>,
}

/// The tile type a node belongs to.
fn tile_type_of<'a>(arch: &'a Arch, graph: &RoutingGraph, node: NodeId) -> &'a str {
    let (x, y) = graph.wire(node).tile;
    arch.tile_index_at(x, y)
        .map_or("", |index| arch.tile_types[index].name.as_str())
}

/// Whether a signal on `from` reaches `to` by the wires of `tile` alone,
/// keeping off every wire of `avoid`: for a slice, whether a flip-flop reads
/// a cell of its own slice through the slice's muxes, without the bypass
/// input `avoid` holds. The walk is bounded, as a slice's own wires are a
/// handful from any output to any flip-flop; a walk that runs out answers
/// no, which keeps a wire open that might have been closed.
fn reaches_inside(
    graph: &RoutingGraph,
    tile: (u32, u32),
    from: NodeId,
    to: NodeId,
    avoid: &[NodeId],
) -> bool {
    const BOUND: usize = 64;
    let mut seen: Vec<NodeId> = vec![from];
    let mut work: Vec<NodeId> = vec![from];
    while let Some(node) = work.pop() {
        if node == to {
            return true;
        }
        for pip in graph.outgoing(node) {
            let next = graph.pip(*pip).to;
            let wire = graph.wire(next);
            if wire.global || wire.tile != tile || avoid.contains(&next) || seen.contains(&next) {
                continue;
            }
            if seen.len() >= BOUND {
                return false;
            }
            seen.push(next);
            work.push(next);
        }
    }
    false
}

/// The nodes a pin's node is fed from through connections that cost no
/// bits — its own wire, the fixed site-pin hop, the tile joins — nearest
/// first.
fn fixed_chain(graph: &RoutingGraph, pin: NodeId) -> Vec<NodeId> {
    let mut seen: HashSet<NodeId> = HashSet::from([pin]);
    let mut order = vec![pin];
    let mut next = 0;
    while next < order.len() {
        let node = order[next];
        next += 1;
        for pip in graph.incoming(node) {
            if !graph.pip_bits(*pip).is_empty() {
                continue;
            }
            let from = graph.pip(*pip).from;
            if seen.insert(from) {
                order.push(from);
            }
        }
    }
    order
}

/// Whether `node` is a wire its tile type's `ppips` file says defaults to
/// `VCC_WIRE`.
fn reads_vcc(
    arch: &Arch,
    graph: &RoutingGraph,
    vcc_defaults: &BTreeMap<String, BTreeSet<String>>,
    node: NodeId,
) -> bool {
    vcc_defaults
        .get(tile_type_of(arch, graph, node))
        .is_some_and(|wires| wires.contains(&graph.wire(node).name))
}

/// A one for a pin whose own wires default to nothing, as Vivado makes one
/// for a block RAM's reset: the first programmable pip into `chain` from a
/// bounce wire whose [`fixed_chain`] reaches a wire that defaults to
/// `VCC_WIRE` and carries nothing (`CTRL0.BYP_BOUNCE4`, `BYP_BOUNCE4` being
/// `BYP_ALT4`'s with no switch between). The pip and that chain, or `None`.
fn vcc_source(
    arch: &Arch,
    graph: &RoutingGraph,
    vcc_defaults: &BTreeMap<String, BTreeSet<String>>,
    used: &HashSet<NodeId>,
    ties: &Ties,
    chain: &[NodeId],
) -> Option<(PipId, Vec<NodeId>)> {
    for node in chain {
        for pip in graph.incoming(*node) {
            if graph.pip_bits(*pip).is_empty() {
                continue;
            }
            let from = graph.pip(*pip).from;
            if !graph.wire(from).name.contains("_BOUNCE") {
                continue;
            }
            let behind = fixed_chain(graph, from);
            if behind
                .iter()
                .any(|n| used.contains(n) || ties.zero.contains(n))
            {
                continue;
            }
            if behind
                .iter()
                .any(|n| reads_vcc(arch, graph, vcc_defaults, *n))
            {
                return Some((*pip, behind));
            }
        }
    }
    None
}

/// Ties `pin` to one through one programmable pip of its own input mux, for
/// [`TiePolicy::OneOverMux`]: the first pip into `pin` with bits whose source's
/// [`fixed_chain`] carries no signal and no zero, and holds a wire its tile
/// type's `ppips` file says defaults to `VCC_WIRE`. For a `BUFGCE`'s `I1` that
/// is `CLK_BUFG_IMUX<24 + n % 4>_<n / 4>`, the interconnect's `IMUX` behind it
/// left undriven, which is Vivado's choice whenever `I0` does not take that
/// `IMUX`. When `I0` does, Vivado ties `I1` through the mux's other `IMUX`,
/// the option with no bits (`bufgce_sites`, eight buffers fed from the
/// fabric), and this finds nothing free, which writes the same.
fn tie_one_over_mux(
    arch: &Arch,
    graph: &RoutingGraph,
    vcc_defaults: &BTreeMap<String, BTreeSet<String>>,
    used: &HashSet<NodeId>,
    ties: &mut Ties,
    pin: NodeId,
) -> Result<(), String> {
    if used.contains(&pin) || ties.zero.contains(&pin) {
        return Err("the pin carries a signal or a zero".to_owned());
    }
    for pip in graph.incoming(pin) {
        if graph.pip_bits(*pip).is_empty() {
            continue;
        }
        let behind = fixed_chain(graph, graph.pip(*pip).from);
        if behind
            .iter()
            .any(|n| used.contains(n) || ties.zero.contains(n))
        {
            continue;
        }
        if behind
            .iter()
            .any(|n| reads_vcc(arch, graph, vcc_defaults, *n))
        {
            ties.pips.push(*pip);
            ties.one.insert(pin);
            ties.one.extend(behind);
            return Ok(());
        }
    }
    Err("no input of the pin's mux reads one undriven and is free".to_owned())
}

/// Ties `pin` to zero behind its own input mux, for
/// [`TiePolicy::ClockZeroOverMux`]: the first pip into `pin` with bits from a
/// `*_IN2_INT` wire, the mux's input from the interconnect, whose source a
/// ground reaches as [`tie`] or [`tie_over_bounce`] reaches one. Vivado's road
/// to a clock manager's unused `CLKIN2`: `GND_WIRE`, `GFAN1`, `FAN_ALT5`,
/// `FAN_BOUNCE5`, `CLK1` of the interconnect beside it, then
/// `CMT_LR_LOWER_B_MMCM_CLKIN2.CMT_R_LOWER_B_CLK_IN2_INT` (the `MMCME2_BASE`
/// and `MMCME2_ADV` probes; the `PLLE2_*` likewise, on `CLK0`).
fn tie_zero_over_mux(
    arch: &Arch,
    graph: &RoutingGraph,
    vcc_defaults: &BTreeMap<String, BTreeSet<String>>,
    used: &HashSet<NodeId>,
    ties: &mut Ties,
    pin: NodeId,
) -> Result<(), String> {
    if used.contains(&pin) || ties.one.contains(&pin) {
        return Err("the pin carries a signal or a one".to_owned());
    }
    for pip in graph.incoming(pin) {
        if graph.pip_bits(*pip).is_empty()
            || !graph.wire(graph.pip(*pip).from).name.ends_with("IN2_INT")
        {
            continue;
        }
        let from = graph.pip(*pip).from;
        if used.contains(&from) || ties.one.contains(&from) {
            continue;
        }
        let tied = tie(arch, graph, vcc_defaults, used, ties, from, Bit::Zero)
            .or_else(|_| tie_over_bounce(graph, used, ties, from));
        if tied.is_ok() {
            ties.pips.push(*pip);
            ties.zero.insert(pin);
            return Ok(());
        }
    }
    Err("no input of the pin's mux from the interconnect can be grounded".to_owned())
}

/// The direct output (`<A-D>`, the table's `O6`) of each lookup table of every
/// slice no instance of `netlist` is placed in, and that no route of the design
/// uses: a table nothing configured holds zeros, so its output reads zero
/// whatever its inputs do, and the slice has no bit of its own to set for it.
fn empty_slice_outputs(
    graph: &RoutingGraph,
    netlist: &Netlist,
    placement: &Placement,
    used: &HashSet<NodeId>,
) -> HashSet<NodeId> {
    // `SLICEL_X1` of `SLICEL_X1_ALUT`: the slice a bel is of.
    let slice_of = |bel: &str| -> Option<String> {
        let mut parts = bel.splitn(3, '_');
        let (base, index) = (parts.next()?, parts.next()?);
        (matches!(base, "SLICEL" | "SLICEM") && index.starts_with('X'))
            .then(|| format!("{base}_{index}"))
    };
    let mut occupied: HashSet<((u32, u32), String)> = HashSet::new();
    for index in 0..netlist.instances.len() {
        if let Some(site) = placement.site_of(index) {
            let site = &graph.sites[site];
            if let Some(slice) = slice_of(&site.bel) {
                occupied.insert((site.tile, slice));
            }
        }
    }
    let mut out = HashSet::new();
    for site in &graph.sites {
        let Some(slice) = slice_of(&site.bel) else {
            continue;
        };
        let lut = site.bel.rsplit('_').next().unwrap_or("");
        if lut.len() != 4 || !lut.ends_with("LUT") || occupied.contains(&(site.tile, slice)) {
            continue;
        }
        if let Some(node) = site.pin("o")
            && !used.contains(&node)
        {
            out.insert(node);
        }
    }
    out
}

/// Ties a clock input behind its own input mux to zero from an empty slice's
/// lookup table, for [`TiePolicy::ClockZeroOverMux`] when no bounce reaches a
/// free ground fan: the first pip into `pin` from a `*_IN2_INT` wire, and the
/// way to that wire, of at most three pips over free wires, from a node of
/// `grounds` ([`empty_slice_outputs`]), the fewest pips first.
///
/// Vivado's road to a `PLLE2_ADV`'s unused `CLKIN2` where `CLKIN1`, a clock on
/// the interconnect, has taken the interconnect's one bounce, `FAN_BOUNCE5`
/// (the `PLLE2_BASE` and `PLLE2_ADV` probes on this flow's placement, XC7A100T,
/// 2026-11-18): `GND` from `CLBLM_M_A` of an empty `SLICEM` beside it,
/// `INT_R.ER1BEG1.LOGIC_OUTS12`, `INT_L.CLK_L0.ER1END1` and the mux's
/// `CLK_IN2_INT`. Until 2026-11-19 this flow left that `CLKIN2` on the mux's
/// option with no bits.
fn tie_zero_over_slice(
    graph: &RoutingGraph,
    used: &HashSet<NodeId>,
    grounds: &HashSet<NodeId>,
    ties: &mut Ties,
    pin: NodeId,
) -> Result<(), String> {
    if used.contains(&pin) || ties.one.contains(&pin) {
        return Err("the pin carries a signal or a one".to_owned());
    }
    // A wire already tied, either way, has its driver: a second would fight it.
    let free = |ties: &Ties, node: NodeId| {
        !used.contains(&node) && !ties.one.contains(&node) && !ties.zero.contains(&node)
    };
    for into in graph.incoming(pin) {
        if graph.pip_bits(*into).is_empty()
            || !graph.wire(graph.pip(*into).from).name.ends_with("IN2_INT")
        {
            continue;
        }
        let start = graph.pip(*into).from;
        if !free(ties, start) {
            continue;
        }
        // Backwards, a programmable pip a step and a fixed hop free, to the
        // first ground: `came` is how each node was reached, the pip from it.
        let mut came: HashMap<NodeId, PipId> = HashMap::new();
        let mut seen: HashSet<NodeId> = HashSet::from([start]);
        let mut level = vec![start];
        let mut found = None;
        'search: for _ in 0..=3 {
            // The level's fixed hops first, which cost nothing.
            let mut i = 0;
            while i < level.len() {
                let node = level[i];
                i += 1;
                if grounds.contains(&node) {
                    found = Some(node);
                    break 'search;
                }
                for pip in graph.incoming(node) {
                    let from = graph.pip(*pip).from;
                    if graph.pip_bits(*pip).is_empty() && free(ties, from) && seen.insert(from) {
                        came.insert(from, *pip);
                        level.push(from);
                    }
                }
            }
            let mut next = Vec::new();
            for node in &level {
                for pip in graph.incoming(*node) {
                    let from = graph.pip(*pip).from;
                    if !graph.pip_bits(*pip).is_empty() && free(ties, from) && seen.insert(from) {
                        came.insert(from, *pip);
                        next.push(from);
                    }
                }
            }
            // By name, so that of two grounds as near, the one whose way leaves
            // the interconnect on the wire named first is taken: `LOGIC_OUTS12`
            // (a `SLICEM`'s `A`) before `LOGIC_OUTS8` (the `SLICEL`'s), which
            // is Vivado's choice on both `PLLE2` probes on all three parts. Why
            // it chooses so is not known; this only orders the search.
            next.sort_by(|a, b| graph.wire(*a).name.cmp(&graph.wire(*b).name).then(a.cmp(b)));
            level = next;
        }
        let Some(ground) = found else { continue };
        let mut node = ground;
        ties.zero.insert(node);
        while let Some(pip) = came.get(&node) {
            if !graph.pip_bits(*pip).is_empty() {
                ties.pips.push(*pip);
            }
            node = graph.pip(*pip).to;
            ties.zero.insert(node);
        }
        ties.pips.push(*into);
        ties.zero.insert(pin);
        return Ok(());
    }
    Err("no empty slice's table reaches the mux's input from the interconnect".to_owned())
}

/// How many programmable pips [`tie_zero_from_table`] goes back from a pin
/// for a ground, and how many wires it looks at before giving up.
const TABLE_TIE_PIPS: usize = 16;
const TABLE_TIE_WIRES: usize = 400_000;

/// Whether a tie's way from a table may pass over `name`, a wire of the
/// interconnect: not over one that is a cell's input or a hop to one (an
/// `IMUX`, a control or clock wire, a bypass or fan wire and its bounce),
/// which would drive that input as well, nor over a ground fan or the clock
/// network.
fn tie_passes(name: &str) -> bool {
    ![
        "IMUX", "CTRL", "CLK", "BYP", "FAN", "BOUNCE", "_ALT", "GND_WIRE", "VCC_WIRE",
    ]
    .iter()
    .any(|part| name.contains(part))
}

/// Each wire an empty slice's table output reaches with no switch between
/// (`grounds`, [`empty_slice_outputs`]: the output itself, the site pin's hop
/// and the tile's joins, as far as the interconnect's `LOGIC_OUTS`), with the
/// wires from the output to it: where a table's zero enters the interconnect.
fn table_grounds(
    graph: &RoutingGraph,
    used: &HashSet<NodeId>,
    grounds: &HashSet<NodeId>,
) -> HashMap<NodeId, Vec<NodeId>> {
    let mut sorted: Vec<NodeId> = grounds.iter().copied().collect();
    sorted.sort_unstable();
    let mut out: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for ground in sorted {
        if used.contains(&ground) {
            continue;
        }
        let mut work = vec![vec![ground]];
        while let Some(path) = work.pop() {
            let node = path[path.len() - 1];
            if out.contains_key(&node) {
                continue;
            }
            if path.len() < 4 {
                for pip in graph.outgoing(node) {
                    let to = graph.pip(*pip).to;
                    if graph.pip_bits(*pip).is_empty() && !used.contains(&to) && !path.contains(&to)
                    {
                        let mut longer = path.clone();
                        longer.push(to);
                        work.push(longer);
                    }
                }
            }
            out.insert(node, path);
        }
    }
    out
}

/// Ties a slice's bypass input `pin` to zero from an empty slice's lookup
/// table, when its tile's ground fan is not free: back from the wire behind
/// the pin (`BYP_ALT<n>`) over wires of the interconnect nothing uses, the
/// fewest pips first, to where an empty slice's table enters the
/// interconnect (`grounds`, [`table_grounds`]) or to a wire an earlier such
/// tie already holds at zero.
///
/// A bypass input's ground is one fan of its interconnect tile ([`tie`]):
/// `BYP_ALT0`, `1`, `4` and `5` hang off `GFAN0` and the other four off
/// `GFAN1`, and nothing else in the tile is a ground. The same two fans are
/// the only way a signal on the global clock network reaches a slice's
/// control pins, so a reset or an enable on a global buffer takes one in
/// every tile it resets a flip-flop in, and a flip-flop there whose data is a
/// constant zero on a lane of that fan had no ground: the build stopped after
/// its route, `no free GND_WIRE path`, on every seed (2026-12-12; a design
/// with a `BUFG` on its reset and registers that reset to one and load
/// zero). The fan is reserved for the tie before routing
/// ([`XrayFabric::bypass_tie_wires`]), at a cost the reset pays because it
/// has no other way in.
///
/// The way back is over the interconnect tiles' own wires alone, and of
/// those only the ones that are no cell's input ([`tie_passes`]): a
/// programmable pip, or a wire's join from one tile to the next. Never a
/// wire of a logic tile but the table's own output and its hop to the
/// interconnect, since a fixed hop followed backwards there would be a way
/// through a cell.
///
/// A table nothing configures holds zeros and its output reads zero, which
/// is the ground Vivado's `GND` net takes where the fans are spent
/// ([`tie_zero_over_slice`], measured on a `PLLE2_ADV`'s `CLKIN2`). That
/// Vivado ties a flip-flop's data so is inferred, as the tie itself is
/// (`super::ffdata`).
fn tie_zero_from_table(
    arch: &Arch,
    graph: &RoutingGraph,
    used: &HashSet<NodeId>,
    grounds: &HashMap<NodeId, Vec<NodeId>>,
    ties: &mut Ties,
    pin: NodeId,
) -> Result<(), String> {
    let chain = fixed_chain(graph, pin);
    let free = |ties: &Ties, node: NodeId| {
        !used.contains(&node) && !ties.one.contains(&node) && !ties.zero.contains(&node)
    };
    if !chain.iter().all(|node| free(ties, *node)) {
        return Err("the wire behind the pin carries a signal or another tie".to_owned());
    }
    // Backwards over the interconnect's own wires, a programmable pip a
    // step and a wire's joins from tile to tile free: `came` is how each
    // wire was reached, the pip out of it.
    let passes = |node: NodeId| {
        matches!(tile_type_of(arch, graph, node), "INT_L" | "INT_R")
            && tie_passes(&graph.wire(node).name)
    };
    // A wire an earlier tie of this kind holds at zero is a ground as good
    // as the table it came from.
    let ground_at = |ties: &Ties, node: NodeId| {
        (ties.zero.contains(&node) && !used.contains(&node) && passes(node))
            || grounds
                .get(&node)
                .is_some_and(|path| path.iter().all(|n| free(ties, *n)))
    };
    let mut came: HashMap<NodeId, PipId> = HashMap::new();
    let mut seen: HashSet<NodeId> = chain.iter().copied().collect();
    let mut level = chain.clone();
    let mut found = None;
    'search: for depth in 0..=TABLE_TIE_PIPS {
        // The level's joins first, which cost nothing; not the pin's own
        // chain's, which is the pin.
        let mut i = 0;
        while depth > 0 && i < level.len() {
            let node = level[i];
            i += 1;
            for pip in graph.incoming(node) {
                let from = graph.pip(*pip).from;
                if !graph.pip_bits(*pip).is_empty() || !seen.insert(from) {
                    continue;
                }
                if ground_at(ties, from) {
                    came.insert(from, *pip);
                    found = Some(from);
                    break 'search;
                }
                if passes(from) && free(ties, from) {
                    came.insert(from, *pip);
                    level.push(from);
                }
            }
        }
        let mut next = Vec::new();
        for node in &level {
            for pip in graph.incoming(*node) {
                let from = graph.pip(*pip).from;
                if graph.pip_bits(*pip).is_empty() || !seen.insert(from) {
                    continue;
                }
                if ground_at(ties, from) {
                    came.insert(from, *pip);
                    found = Some(from);
                    break 'search;
                }
                if passes(from) && free(ties, from) {
                    came.insert(from, *pip);
                    next.push(from);
                }
            }
        }
        if next.is_empty() || seen.len() > TABLE_TIE_WIRES {
            break;
        }
        level = next;
    }
    let Some(ground) = found else {
        return Err(format!(
            "and no empty slice's lookup table reaches it over free wires within \
             {TABLE_TIE_PIPS} pips"
        ));
    };
    if let Some(path) = grounds.get(&ground) {
        ties.zero.extend(path.iter().copied());
    }
    let mut node = ground;
    ties.zero.insert(node);
    while let Some(pip) = came.get(&node) {
        if !graph.pip_bits(*pip).is_empty() {
            ties.pips.push(*pip);
        }
        node = graph.pip(*pip).to;
        ties.zero.insert(node);
    }
    ties.zero.extend(chain);
    Ok(())
}

/// Ties a clock pin's node to zero over a bounce: the first node of its
/// [`fixed_chain`] that a programmable pip reaches from a `*_BOUNCE*` wire, whose
/// own fixed chain a programmable pip reaches from a ground fan. Three pips and
/// the fan's `GND_WIRE` hop, which is the road Vivado takes to a `STARTUPE2`'s
/// clock (`INT_L.CLK_L1.FAN_BOUNCE5`, `FAN_ALT5.GFAN1`, `GFAN1.GND_WIRE`, in
/// `testdata/fpga/vivado/config/`).
fn tie_over_bounce(
    graph: &RoutingGraph,
    used: &HashSet<NodeId>,
    ties: &mut Ties,
    pin: NodeId,
) -> Result<(), String> {
    let chain = fixed_chain(graph, pin);
    let free = |ties: &Ties, node: &NodeId| !used.contains(node) && !ties.one.contains(node);
    if !chain.iter().all(|n| free(ties, n)) {
        return Err("the pin's wire is in use".to_owned());
    }
    for node in &chain {
        for into in graph.incoming(*node) {
            if graph.pip_bits(*into).is_empty() {
                continue;
            }
            let bounce = graph.pip(*into).from;
            if !graph.wire(bounce).name.contains("_BOUNCE") {
                continue;
            }
            let behind = fixed_chain(graph, bounce);
            if !behind.iter().all(|n| free(ties, n)) {
                continue;
            }
            for alt in &behind {
                for from_fan in graph.incoming(*alt) {
                    if graph.pip_bits(*from_fan).is_empty() {
                        continue;
                    }
                    let fan = graph.pip(*from_fan).from;
                    if !free(ties, &fan) {
                        continue;
                    }
                    let ground = graph.incoming(fan).iter().copied().find(|p| {
                        !graph.pip_bits(*p).is_empty()
                            && graph.wire(graph.pip(*p).from).name == "GND_WIRE"
                    });
                    let Some(ground) = ground else { continue };
                    if !ties.zero.contains(&fan) {
                        ties.pips.push(ground);
                        ties.zero.insert(fan);
                        ties.zero.insert(graph.pip(ground).from);
                    }
                    ties.pips.push(*from_fan);
                    ties.pips.push(*into);
                    ties.zero.extend(behind);
                    ties.zero.extend(chain);
                    return Ok(());
                }
            }
        }
    }
    Err("no bounce reaches a free ground fan".to_owned())
}

/// Ties one input pin's node to `value`.
///
/// A zero: the first node of the pin's [`fixed_chain`] that a programmable
/// pip reaches from a node which itself is reachable by a programmable pip
/// from a `GND_WIRE` — in an interconnect tile, `GFAN0` or `GFAN1` — and
/// whose source is not carrying a routed signal or a one. Both pips are
/// switched on (the `GND_WIRE` hop once per tile). A one: some node of the
/// chain must be a wire its tile type's `ppips` file says defaults to
/// `VCC_WIRE`, and no node of the chain may be driven by anything; or,
/// when none is, one pip from such a wire ([`vcc_source`]).
fn tie(
    arch: &Arch,
    graph: &RoutingGraph,
    vcc_defaults: &BTreeMap<String, BTreeSet<String>>,
    used: &HashSet<NodeId>,
    ties: &mut Ties,
    pin: NodeId,
    value: Bit,
) -> Result<(), String> {
    // A `DSP48E1`'s pin with a mux of its own takes either constant right at
    // the pin, with nothing behind it involved. See `super::dsp`.
    let local = if value == Bit::One {
        "DSP_VCC_"
    } else {
        "DSP_GND_"
    };
    if let Some(pip) = graph
        .incoming(pin)
        .iter()
        .copied()
        .find(|p| graph.wire(graph.pip(*p).from).name.starts_with(local))
    {
        ties.pips.push(pip);
        return Ok(());
    }
    let chain = fixed_chain(graph, pin);
    let name = |node: NodeId| graph.wire(node).full_name();
    for node in &chain {
        if used.contains(node) {
            return Err(format!(
                "`{}` is behind the pin and carries a routed signal",
                name(*node)
            ));
        }
        let other = if value == Bit::One {
            &ties.zero
        } else {
            &ties.one
        };
        if other.contains(node) {
            return Err(format!(
                "`{}` is behind the pin and is already tied the other way",
                name(*node)
            ));
        }
    }
    if value == Bit::One {
        let default = chain
            .iter()
            .any(|node| reads_vcc(arch, graph, vcc_defaults, *node));
        if default {
            ties.one.extend(chain);
            return Ok(());
        }
        // A `CTRL` wire has no default of its own, and Vivado gives one a hop
        // from a bounce wire that does (`CTRL_L0.BYP_BOUNCE4`, in
        // `dsp::sweep.txt`'s `tie_one`, and every block RAM's reset held
        // through its inverter); a block RAM's register clock likewise
        // (`CLK0.FAN_BOUNCE5`). See [`vcc_source`].
        let Some((pip, behind)) = vcc_source(arch, graph, vcc_defaults, used, ties, &chain) else {
            return Err(format!(
                "nothing behind `{}` defaults to VCC_WIRE, and no pip reaches it from a wire \
                 that does and that nothing drives",
                name(pin)
            ));
        };
        ties.pips.push(pip);
        ties.one.extend(chain);
        ties.one.extend(behind);
        return Ok(());
    }
    if chain.iter().any(|node| ties.zero.contains(node)) {
        ties.zero.extend(chain);
        return Ok(());
    }
    // A bounce another tie has grounded already, before a fan: Vivado's
    // `GND` net takes `FAN_BOUNCE5` onto an `IMUX` that reaches it once a clock
    // pin's tie has grounded it, and a fan otherwise (a clock manager's DRP
    // pins, `super::cmt::wants`).
    for node in &chain {
        for pip in graph.incoming(*node) {
            let from = graph.pip(*pip).from;
            if !graph.pip_bits(*pip).is_empty()
                && ties.zero.contains(&from)
                && !used.contains(&from)
                && graph.wire(from).name.contains("_BOUNCE")
            {
                ties.pips.push(*pip);
                ties.zero.extend(chain);
                return Ok(());
            }
        }
    }
    for node in &chain {
        for pip in graph.incoming(*node) {
            if graph.pip_bits(*pip).is_empty() {
                continue;
            }
            let fan = graph.pip(*pip).from;
            if used.contains(&fan) || ties.one.contains(&fan) {
                continue;
            }
            let ground = graph.incoming(fan).iter().copied().find(|p| {
                !graph.pip_bits(*p).is_empty() && graph.wire(graph.pip(*p).from).name == "GND_WIRE"
            });
            let Some(ground) = ground else { continue };
            if !ties.zero.contains(&fan) {
                ties.pips.push(ground);
                ties.zero.insert(fan);
                ties.zero.insert(graph.pip(ground).from);
            }
            ties.pips.push(*pip);
            ties.zero.extend(chain);
            return Ok(());
        }
    }
    Err(format!(
        "no free GND_WIRE path reaches `{}` within two pips. An interconnect tile has exactly \
         two ground fans — `GFAN0` serves half its `IMUX`es and `GFAN1` the other half — and the \
         router competes for both, so this says the fan this pin's `IMUX` is reachable from \
         carries a signal. An **address** bit never asks this any more — one below the width \
         mode's own range is a bit the block does not read and gets `TiePolicy::Idle`, and one \
         inside it is a bit the design drives — so this is a pin nothing connects at all, and \
         the ways out are to connect it or to leave the port it belongs to entirely unused, \
         which also makes it idle and lets it go untied",
        name(pin)
    ))
}

/// A `RAMB36E1` port written narrower than 18 bits, its data inputs as
/// Vivado wires them (`b36_w1`, `b36_w9`, `b36_w4`): written one bit wide,
/// `DI[0]` reaches both halves' first data pin and `DI[1]` nothing; nine
/// wide, `DIP[0]` both halves' first parity pin and `DIP[1]` nothing; four,
/// two or one wide, neither `DIP[0]` nor `DIP[1]` anything (`DIP[3:2]` stay
/// on their pins, which those modes do not read either). A half holds every other word
/// there, so the bit must reach the half the address picks, which is either.
/// [`ramb36_pins`] alone would have put a one-bit port's upper half on
/// `DI[1]`, which the cell does not read in that mode, and none of this
/// flow's checks could see it: every bit decodes, and the netlist's
/// simulation never sees pins.
fn narrow_ramb36_inputs(netlist: &mut Netlist, index: usize, port: usize, width: i64) {
    let p = format!("p{port}_");
    let pins: Vec<usize> = netlist.instances[index]
        .pins
        .iter()
        .copied()
        .filter(|pin| {
            let role = &netlist.pins[*pin].role;
            role.starts_with(&format!("{p}din"))
        })
        .collect();
    for pin in pins {
        let role = netlist.pins[pin].role.clone();
        let reaches = ramb36_input_roles(width, &role);
        if reaches.len() == 1 && reaches[0] == role {
            continue;
        }
        let source = netlist.pins[pin].clone();
        if let Some(signal) = netlist.pins[pin].signal.take() {
            netlist.signals[signal].sinks.retain(|p| *p != pin);
        }
        netlist.pins[pin].constant = None;
        netlist.pins[pin].role = format!("cell_{role}");
        for to in reaches {
            let mut copy = source.clone();
            copy.role = to;
            netlist.pins.push(copy);
            let at = netlist.pins.len() - 1;
            netlist.instances[index].pins.push(at);
            if let Some(signal) = netlist.pins[at].signal {
                netlist.signals[signal].sinks.push(at);
            }
        }
    }
}

/// A FIFO's pins as Vivado wires them, on the netlist before placement: the
/// output register's clock (`p0_regclk`) on `RDCLK`'s signal when `DO_REG` is
/// 1 and the constant one otherwise, as a block RAM's
/// ([`XrayFabric::spread_block_ram_pins`]); and each data input of the cell
/// (`fifo_di<i>`, `fifo_dip<i>`) moved onto the site pins its width puts it
/// on ([`super::fifo::input_roles`]), or onto none, where it keeps its signal
/// off the netlist's routes under a role no site has (`cell_fifo_di20`).
/// Without it a `FIFO18E1` 36 wide would take its low half-word on port B,
/// which is where 18 wide puts it and where Vivado's 36 wide does not.
fn spread_fifo_pins(netlist: &mut Netlist, index: usize, shape: super::fifo::Shape) {
    let clock = netlist.instances[index]
        .pins
        .iter()
        .map(|p| &netlist.pins[*p])
        .find(|p| p.role == "p0_clk")
        .and_then(|p| p.signal);
    let (signal, constant) = match clock {
        Some(signal) if shape.registered => (Some(signal), None),
        _ => (None, Some(Bit::One)),
    };
    netlist.pins.push(crate::fpga::place::NetPin {
        instance: index,
        port: "RDRCLK".to_owned(),
        bit: 0,
        role: "p0_regclk".to_owned(),
        output: false,
        signal,
        constant,
    });
    let pin = netlist.pins.len() - 1;
    netlist.instances[index].pins.push(pin);
    if let Some(signal) = signal {
        netlist.signals[signal].sinks.push(pin);
    }
    let pins: Vec<usize> = netlist.instances[index]
        .pins
        .iter()
        .copied()
        .filter(|pin| netlist.pins[*pin].role.starts_with(super::fifo::CELL_ONLY))
        .collect();
    for pin in pins {
        let role = netlist.pins[pin].role.clone();
        let reaches = super::fifo::input_roles(shape, &role);
        let source = netlist.pins[pin].clone();
        if let Some(signal) = netlist.pins[pin].signal.take() {
            netlist.signals[signal].sinks.retain(|p| *p != pin);
        }
        netlist.pins[pin].constant = None;
        netlist.pins[pin].role = format!("cell_{role}");
        for to in reaches {
            let mut copy = source.clone();
            copy.role = to;
            netlist.pins.push(copy);
            let at = netlist.pins.len() - 1;
            netlist.instances[index].pins.push(at);
            if let Some(signal) = netlist.pins[at].signal {
                netlist.signals[signal].sinks.push(at);
            }
        }
    }
}

/// The site roles a `RAMB36E1`'s data input role reaches when its port is
/// written `width` bits wide: see `narrow_ramb36_inputs`. `p0_din0` of a
/// one-bit port is `["p0_din0", "p0_din1"]`, its `p0_din1` is `[]`, and any
/// role this does not change is itself alone.
#[must_use]
pub fn ramb36_input_roles(width: i64, role: &str) -> Vec<String> {
    let Some((port, rest)) = role.split_once('_') else {
        return vec![role.to_owned()];
    };
    let (parity, bit) = match rest.strip_prefix("dinp") {
        Some(bit) => (true, bit),
        None => match rest.strip_prefix("din") {
            Some(bit) => (false, bit),
            None => return vec![role.to_owned()],
        },
    };
    let Ok(bit) = bit.parse::<u32>() else {
        return vec![role.to_owned()];
    };
    let both = |kind: &str| vec![format!("{port}_{kind}0"), format!("{port}_{kind}1")];
    match (width, parity, bit) {
        (1, false, 0) => both("din"),
        (1, false, 1) => Vec::new(),
        (9, true, 0) => both("dinp"),
        (9, true, 1) => Vec::new(),
        // And at width 0, the library's default, as at 1, 2 and 4: Vivado
        // gives those two parity bits no load (the `RAMB36E1` probe, no width
        // given: its routes of this flow's placement left `DIPBDIP[0]` and
        // `[1]` as partial antennas, `RTSTAT-5`, and the other bits loaded;
        // 2026-11-20).
        (0 | 1 | 2 | 4, true, 0 | 1) => Vec::new(),
        _ => vec![role.to_owned()],
    }
}

impl XrayFabric {
    /// Gives every block RAM's write-enable site pins the cell bits Vivado
    /// gives them, and its output registers' clocks theirs, in the Vivado
    /// model; nothing in the legacy one. Returns the number of cells it
    /// rewired.
    ///
    /// **The register clocks.** A site has a clock pin for each port's
    /// output register, `REGCLKARDRCLK` and `REGCLKB`, and the cell has no
    /// port for them. Vivado routes the port's own clock to it when
    /// `DO<x>_REG` is 1 (`b18_doreg`: `CLKARDCLK` reaches the site's
    /// `RDCLK` and `RDRCLK`), and otherwise a one with `ZINV_REGCLK<x>`
    /// clear. So each port gets a pin `p<port>_regclk`: on the clock's
    /// signal, or the constant one. Before this, a registered output in a
    /// bitstream of this flow had every feature Vivado's has and no clock:
    /// a fault every bit decoding, every arc matching and the netlist's
    /// simulation all pass, which Vivado's router found, asked to finish
    /// Reticle's routes (`VCCNet ... REGCLKB` unroutable).
    ///
    /// A cell's `WEA[k]` is one netlist pin, `p0_we<k>`, but the site has
    /// more write-enable pins than the cell has bits, and which bit each
    /// one carries depends on the widths: [`write_enable_lanes`] has
    /// Vivado's answer. So the cell's pins become the site's, one per pin
    /// `p0_we<i>` of `bel_pins_in` and `ramb36_pins`, each carrying
    /// what the cell's bit for that lane carried, and a lane Vivado holds
    /// low the constant zero, which the tie pass grounds. A cell bit no
    /// lane carries (`WEA[1]` of a 9-bit port, which Vivado leaves
    /// unconnected) keeps its pin with no signal and a role no site has.
    ///
    /// Run on the netlist before placement, so that the routes, the ties
    /// and [`XrayFabric::block_ram_ground_fans`] all see the site's pins.
    pub fn spread_block_ram_pins(
        &self,
        design: &Design,
        module: ModuleId,
        netlist: &mut Netlist,
    ) -> usize {
        if self.block_ram.model != LutRamModel::Vivado {
            return 0;
        }
        let Some(m) = design.modules.get(module) else {
            return 0;
        };
        let mut rewired = 0;
        for index in 0..netlist.instances.len() {
            let primitive = netlist.instances[index].primitive.clone();
            if !is_block_ram(&primitive) {
                continue;
            }
            let cell = m.cells.get(netlist.instances[index].cell);
            let params = |name: &str| cell.and_then(|c| c.params.get(name)).cloned();
            if super::fifo::is_fifo(&primitive) {
                // A FIFO refused for its parameters is refused with the reason
                // when it is configured, before anything is written.
                if let Ok(shape) = super::fifo::check(&primitive, &params) {
                    spread_fifo_pins(netlist, index, shape);
                }
                rewired += 1;
                continue;
            }
            for port in 0..2usize {
                let registered = params(["DOA_REG", "DOB_REG"][port])
                    .and_then(|v| v.as_int())
                    .unwrap_or(0)
                    == 1;
                let clock = netlist.instances[index]
                    .pins
                    .iter()
                    .map(|p| &netlist.pins[*p])
                    .find(|p| p.role == format!("p{port}_clk"))
                    .and_then(|p| p.signal);
                let (signal, constant) = match clock {
                    Some(signal) if registered => (Some(signal), None),
                    _ => (None, Some(Bit::One)),
                };
                netlist.pins.push(crate::fpga::place::NetPin {
                    instance: index,
                    port: format!("REGCLK{}", if port == 0 { "ARDRCLK" } else { "B" }),
                    bit: 0,
                    role: format!("p{port}_regclk"),
                    output: false,
                    signal,
                    constant,
                });
                let pin = netlist.pins.len() - 1;
                netlist.instances[index].pins.push(pin);
                if let Some(signal) = signal {
                    netlist.signals[signal].sinks.push(pin);
                }
                let prefix = format!("p{port}_we");
                let old: Vec<usize> = netlist.instances[index]
                    .pins
                    .iter()
                    .copied()
                    .filter(|pin| {
                        netlist.pins[*pin]
                            .role
                            .strip_prefix(&prefix)
                            .is_some_and(|k| k.parse::<u32>().is_ok())
                    })
                    .collect();
                let bit_of = |pin: usize| -> u32 {
                    netlist.pins[pin].role[prefix.len()..]
                        .parse()
                        .unwrap_or(u32::MAX)
                };
                let sources: BTreeMap<u32, (Option<usize>, Option<Bit>, String)> = old
                    .iter()
                    .map(|pin| {
                        let p = &netlist.pins[*pin];
                        (bit_of(*pin), (p.signal, p.constant, p.port.clone()))
                    })
                    .collect();
                let port_name = sources.values().next().map_or_else(
                    || if port == 0 { "WEA" } else { "WEBWE" }.to_owned(),
                    |s| s.2.clone(),
                );
                // Off the signals they were on: each pin is given its
                // lane's source below, or nothing.
                for pin in &old {
                    if let Some(signal) = netlist.pins[*pin].signal.take() {
                        netlist.signals[signal].sinks.retain(|p| p != pin);
                    }
                    netlist.pins[*pin].constant = None;
                    let bit = netlist.pins[*pin].bit;
                    netlist.pins[*pin].role = format!("cell_{prefix}{bit}");
                }
                let mut spare = old.into_iter();
                for (lane, bit) in write_enable_lanes(&primitive, port, &params)
                    .into_iter()
                    .enumerate()
                {
                    let (signal, constant) = match bit {
                        Some(bit) => match sources.get(&bit) {
                            Some((signal, constant, _)) => (*signal, *constant),
                            // The cell does not connect that bit: the lane
                            // has no pin, and the tie pass decides.
                            None => continue,
                        },
                        None => (None, Some(Bit::Zero)),
                    };
                    let pin = match spare.next() {
                        Some(pin) => pin,
                        None => {
                            netlist.pins.push(crate::fpga::place::NetPin {
                                instance: index,
                                port: port_name.clone(),
                                bit: u32::try_from(lane).unwrap_or(0),
                                role: String::new(),
                                output: false,
                                signal: None,
                                constant: None,
                            });
                            let pin = netlist.pins.len() - 1;
                            netlist.instances[index].pins.push(pin);
                            pin
                        }
                    };
                    let p = &mut netlist.pins[pin];
                    p.role = format!("{prefix}{lane}");
                    p.port.clone_from(&port_name);
                    p.bit = bit.unwrap_or(u32::try_from(lane).unwrap_or(0));
                    p.signal = signal;
                    p.constant = constant;
                    if let Some(signal) = signal {
                        netlist.signals[signal].sinks.push(pin);
                    }
                }
                if primitive == "RAMB36E1" {
                    let width = params(["WRITE_WIDTH_A", "WRITE_WIDTH_B"][port])
                        .and_then(|v| v.as_int())
                        .unwrap_or(0);
                    // In `SDP` port A's width is 0 and its data pins carry the
                    // word's upper half (`b36_sdp72`): not a port of width 0.
                    let sdp =
                        matches!(params("RAM_MODE"), Some(AttrValue::String(m)) if m == "SDP");
                    let width = if sdp && width == 0 { 72 } else { width };
                    narrow_ramb36_inputs(netlist, index, port, width);
                }
            }
            rewired += 1;
        }
        rewired
    }

    /// What every input pin of one placed `RAMB18E1` is to be made to
    /// read, appended to `wants`: the pins a signal reaches are left
    /// alone, every other one gets a [`TiePolicy`]. `is_routed` says which
    /// signals reach their pins; before routing it is "all of them", which
    /// is what [`XrayFabric::block_ram_ground_fans`] asks.
    #[allow(clippy::too_many_arguments, reason = "one instance's whole context")]
    fn instance_wants(
        model: LutRamModel,
        params: &dyn Fn(&str) -> Option<AttrValue>,
        instance: &crate::fpga::place::Instance,
        site: &crate::fpga::arch::ArchSite,
        netlist: &Netlist,
        is_routed: &dyn Fn(usize) -> bool,
        wants: &mut Vec<Want>,
    ) -> Result<(), String> {
        // Every input pin of the bel: routed, a constant, or unconnected.
        let mut given: HashMap<&str, Option<Bit>> = HashMap::new();
        for pin in &instance.pins {
            let pin = &netlist.pins[*pin];
            if pin.output {
                continue;
            }
            let value = match (pin.signal, pin.constant) {
                (Some(signal), _) if is_routed(signal) => None,
                (Some(_), _) => {
                    return Err(format!(
                        "`{}` carries a signal the router did not route",
                        pin.role
                    ));
                }
                (None, Some(bit)) => Some(bit),
                (None, None) => continue,
            };
            given.insert(pin.role.as_str(), value);
        }
        // The data bits some port's output is routed from: a `din<i>`
        // outside this set stores a value nobody reads.
        let read: HashSet<u32> = instance
            .pins
            .iter()
            .map(|pin| &netlist.pins[*pin])
            .filter(|pin| pin.output)
            .filter(|pin| pin.signal.is_some_and(is_routed))
            .filter_map(|pin| pin.role.split_once("_dout"))
            .filter_map(|(_, bit)| bit.parse::<u32>().ok())
            .collect();
        // Whether the port a role belongs to is ever enabled: its
        // enable is routed or tied to one.
        let enabled = |role: &str| -> bool {
            let port = role.strip_prefix(TIE_ONLY).unwrap_or(role);
            let Some((port, _)) = port.split_once('_') else {
                return true;
            };
            !matches!(
                given.get(format!("{port}_en").as_str()),
                None | Some(Some(Bit::Zero))
            )
        };
        let held = held_by_inversion(model, params, instance, netlist);
        for (role, node) in &site.pins {
            if is_output(role) {
                continue;
            }
            // A `FIFO36E1`'s upper half's enables, which Vivado holds low
            // through their inverters whatever the cell's are: see
            // `super::fifo::fifo36_pins`.
            if role.ends_with("_enu") {
                wants.push((TiePolicy::One, instance.name.clone(), role.clone(), *node));
                continue;
            }
            if INVERTED_LOW
                .iter()
                .any(|(r, pin)| r == role && held.contains(pin))
            {
                wants.push((TiePolicy::One, instance.name.clone(), role.clone(), *node));
                continue;
            }
            // A cascade's input not routed from the block below: no
            // interconnect reaches it, so a constant on it is nothing to make
            // (`bram/b36_cascade`'s lower block ties it low; Vivado's netlist
            // of `memarr/sdp_65536x1` has `<const1>`), and only an `UPPER`
            // block reads it.
            if role.ends_with("_cascadein") {
                continue;
            }
            // An address bit below the width mode's own range, or a data
            // bit nothing stores or nothing reads, is one that does not matter,
            // whether the netlist gives it a constant or nothing at all,
            // so it must not be able to fail a build: see
            // [`unused_address_bit`] and [`unused_data_bit`].
            let idle = unused_address_bit(role, &params) || unused_data_bit(role, &params, &read);
            // Vivado ties such a bit to its `VCC`, which is the
            // interconnect's own default: no pip, and no ground fan spent
            // (`testdata/fpga/vivado/bram/ib_1024x18`: `ADDRARDADDR[3:0]`
            // and the read port's `DIBDI` are on `<const1>`).
            if idle
                && model == LutRamModel::Vivado
                && !matches!(given.get(role.as_str()), Some(None))
            {
                continue;
            }
            let want = match given.get(role.as_str()) {
                Some(None) => continue,
                Some(Some(Bit::Zero)) if idle => TiePolicy::Idle,
                Some(Some(Bit::Zero)) => TiePolicy::Zero,
                Some(Some(Bit::One)) => TiePolicy::One,
                Some(Some(other)) => {
                    return Err(format!("`{role}` is the constant `{other:?}`"));
                }
                None if idle => TiePolicy::Idle,
                None => match tie_policy(role) {
                    // A port whose enable is tied low reads and writes
                    // nothing, so its address is as idle as data.
                    TiePolicy::Zero if !role.ends_with("_en") && !enabled(role) => TiePolicy::Idle,
                    // Vivado grounds an output register's clock enable that
                    // nothing drives (`ib_1024x18`: `REGCEAREGCE` and
                    // `REGCEB` on its `<const0>`).
                    // But not a FIFO's with `EN_SYN` false, which `flow` took
                    // off the cell as Vivado's `opt_design` does, and which
                    // Vivado then leaves on its undriven `IMUX` (the
                    // `FIFO18E1` and `FIFO36E1` probes, 2026-11-19).
                    TiePolicy::Leave
                        if model == LutRamModel::Vivado
                            && role.ends_with("_regce")
                            && !(super::fifo::is_fifo(&instance.primitive)
                                && !matches!(
                                    params("EN_SYN"),
                                    Some(AttrValue::String(ref s)) if s.eq_ignore_ascii_case("TRUE")
                                )) =>
                    {
                        TiePolicy::Zero
                    }
                    other => other,
                },
            };
            if want == TiePolicy::Idle && model == LutRamModel::Vivado {
                continue;
            }
            if want != TiePolicy::Leave {
                wants.push((want, instance.name.clone(), role.clone(), *node));
            }
        }
        Ok(())
    }

    /// The ground fans the block RAMs' zero ties will need, for the router
    /// to leave alone.
    ///
    /// A zero on a block RAM's input is `GND_WIRE -> GFAN<n> -> the input`
    /// in the interconnect tile the input enters from, and a tile has two
    /// such fans. They are ordinary wires to the router, which spends them
    /// on signals as hops, and the tie, made after routing, then finds both
    /// taken: a block RAM's reset arrives on a `CTRL` wire, which has no
    /// default of one to fall back on either. The ChipWhisperer-Husky's
    /// FIFOs failed exactly so. Asked before routing, with every signal
    /// taken to reach its pins, this names every fan that could serve a pin
    /// [`TiePolicy::Zero`] will tie, so that none of them carries a signal.
    /// A fan serves any number of zero ties at once, so reserving it costs
    /// the tie nothing.
    ///
    /// The Vivado model closes more: every wire behind a pin it ties, and
    /// what a one through a pip takes. Those are [`TieWires::held`], for
    /// [`RouteOptions::closed`](crate::fpga::route::RouteOptions::closed),
    /// and the fans and a shift register's enable are [`TieWires::fans`],
    /// closed as they always were. The two are kept apart because how a
    /// wire is closed changes the route: see
    /// [`RouteOptions::closed`](crate::fpga::route::RouteOptions::closed).
    ///
    /// # Errors
    ///
    /// As [`XrayFabric::configure_block_rams`], for an instance it would
    /// refuse anyway.
    pub fn block_ram_ground_fans(
        &self,
        design: &Design,
        module: ModuleId,
        graph: &RoutingGraph,
        netlist: &Netlist,
        placement: &Placement,
    ) -> Result<TieWires, BlockRamError> {
        let Some(m) = design.modules.get(module) else {
            return Ok(TieWires::default());
        };
        let mut wants: Vec<Want> = Vec::new();
        for (index, instance) in netlist.instances.iter().enumerate() {
            if instance.primitive == super::dsp::DSP_PRIMITIVE {
                if let Some(site) = placement.site_of(index) {
                    let cell = m.cells.get(instance.cell);
                    let params = |name: &str| cell.and_then(|c| c.params.get(name)).cloned();
                    super::dsp::wants(
                        &params,
                        instance,
                        &graph.sites[site],
                        netlist,
                        &|_| true,
                        &mut wants,
                    )
                    .map_err(|message| BlockRamError {
                        instance: instance.name.clone(),
                        message,
                    })?;
                }
                continue;
            }
            if !is_block_ram(&instance.primitive) {
                if let Some(site) = placement.site_of(index) {
                    io_logic_wants(instance, &graph.sites[site], netlist, &|_| true, &mut wants);
                    super::config::wants(instance, &graph.sites[site], netlist, &mut wants);
                }
                continue;
            }
            let Some(site) = placement.site_of(index) else {
                continue;
            };
            let site = &graph.sites[site];
            let cell = m.cells.get(instance.cell);
            let own = |name: &str| cell.and_then(|c| c.params.get(name)).cloned();
            let params = site_params(&instance.primitive, &own);
            let model = self.block_ram.model;
            Self::instance_wants(
                model,
                &params,
                instance,
                site,
                netlist,
                &|_| true,
                &mut wants,
            )
            .map_err(|message| BlockRamError {
                instance: instance.name.clone(),
                message,
            })?;
        }
        let mut fans: Vec<NodeId> = Vec::new();
        let mut held: Vec<NodeId> = Vec::new();
        let mut seen: HashSet<NodeId> = HashSet::new();
        // The Vivado model closes a block RAM's tied wires to the router; a
        // DSP's and an IO register's are as they were.
        let ours: HashSet<&str> = netlist
            .instances
            .iter()
            .filter(|i| is_block_ram(&i.primitive))
            .map(|i| i.name.as_str())
            .collect();
        // And an input delay's zeros are closed whatever the model: beside a
        // serialiser the router took `BYP_ALT6`, behind a delay's `CINVCTRL`,
        // as a hop to the serialiser's pins, and the tie Vivado makes there
        // (`ddly_sweep`) could not be made.
        let delays: HashSet<&str> = netlist
            .instances
            .iter()
            .filter(|i| i.primitive == super::idelay::DELAY)
            .map(|i| i.name.as_str())
            .collect();
        // And a distributed RAM's, whatever the model: a zero's `BYP_ALT` or
        // `FAN_ALT` is a hop to a bounce the router likes, and a signal
        // through it would be written into the RAM; and a one is the wire
        // left undriven, which a signal through it would not be.
        let lutrams: HashSet<&str> = netlist
            .instances
            .iter()
            .filter(|i| super::lutram::is_lutram(&i.kind))
            .map(|i| i.name.as_str())
            .collect();
        for (want, instance, role, node) in &wants {
            let vivado = (self.block_ram.model == LutRamModel::Vivado
                && ours.contains(instance.as_str()))
                || (*want == TiePolicy::Zero && delays.contains(instance.as_str()))
                || lutrams.contains(instance.as_str());
            // A shift register's enable reads one because nothing drives its
            // wire, and that wire leads to a bounce the router likes: closed
            // to every signal, as a ground fan is.
            if *want == TiePolicy::One && role == super::srl::CONSTANT_ENABLE {
                fans.extend(fixed_chain(graph, *node));
                continue;
            }
            // A one's wires, and the pip's source a one through a pip will
            // take, closed to the router as a zero's are: a signal through
            // either would be on the pin.
            if *want == TiePolicy::One && vivado {
                let chain = fixed_chain(graph, *node);
                let vcc = &self.block_ram.vcc_defaults;
                let own = chain.iter().any(|n| reads_vcc(&self.arch, graph, vcc, *n));
                let behind = if own {
                    Vec::new()
                } else {
                    vcc_source(
                        &self.arch,
                        graph,
                        vcc,
                        &HashSet::new(),
                        &Ties::default(),
                        &chain,
                    )
                    .map(|(_, behind)| behind)
                    .unwrap_or_default()
                };
                for n in chain.into_iter().chain(behind) {
                    if seen.insert(n) {
                        held.push(n);
                    }
                }
                continue;
            }
            if *want != TiePolicy::Zero {
                continue;
            }
            // The wires a tie will hold, closed to the router too in the
            // Vivado model: a signal the router walked through one of
            // them reaches the pin with no switch in its way, which is how
            // Reticle's signals reached `WEBWE[7:4]` where Vivado grounds
            // them (`docs/fpga-vivado-parity.md`). The legacy model keeps
            // its routes.
            if vivado {
                for behind in fixed_chain(graph, *node) {
                    if seen.insert(behind) {
                        held.push(behind);
                    }
                }
            }
            for behind in fixed_chain(graph, *node) {
                for pip in graph.incoming(behind) {
                    if graph.pip_bits(*pip).is_empty() {
                        continue;
                    }
                    let fan = graph.pip(*pip).from;
                    let grounded = graph.incoming(fan).iter().any(|p| {
                        !graph.pip_bits(*p).is_empty()
                            && graph.wire(graph.pip(*p).from).name == "GND_WIRE"
                    });
                    if grounded && !fans.contains(&fan) {
                        fans.push(fan);
                    }
                }
            }
        }
        Ok(TieWires { fans, held })
    }

    /// The wires Vivado's ground to a carry lane nothing reads will hold: for
    /// [`RouteOptions::closed`](crate::fpga::route::RouteOptions::closed)
    /// (`held`) and closed as a block RAM's ground fans are (`fans`).
    ///
    /// A lane nothing reads has `x` on its generate and no table of its own
    /// (`xray::carry`), and its generate's mux is left on the lane's bypass
    /// input, `<L>X`, which nothing drives, so a route may pass through the
    /// wires into it. The netlist `--vivado-placement` writes has that
    /// generate tied low, and Vivado makes the tie as it makes its own: a
    /// ground fan, `BYP_ALT<n>`, `BYP<n>`, `<L>X` (`docs/fpga-vivado-parity.md`,
    /// "The netlist against Vivado's, placed by Vivado"). The router here
    /// took `BYP_ALT<n>` as a hop to a slice's set/reset, and Vivado, given
    /// every route fixed, stopped at the ground net (`Route 35-341`) on half
    /// the seeds of `sad` (2026-11-09). A lane whose generate is a constant
    /// on its table's `O5` is written so for Vivado instead (`xray::vivado`),
    /// and needs nothing here. A lane whose bypass input a cell of the slice
    /// may need is left alone: lane `A` when the carry in is a signal (on
    /// `AX`), a flip-flop of the lane whose data does not reach it by the
    /// slice's own wires without that input (its lane's sum or carry out, or
    /// a table output its flip-flop mux selects: not another lane's sum, nor
    /// `O5` to `<L>FF`, nor `O6` to `<L>5FF`), and anything in the slice but
    /// its tables, its flip-flops and the carry.
    #[must_use]
    pub fn unread_lane_ties(
        &self,
        graph: &RoutingGraph,
        netlist: &Netlist,
        placement: &Placement,
    ) -> TieWires {
        // A slice's sites by its tile and the bel's prefix (`SLICEL_0`).
        let slice_of = |site: usize| -> Option<((u32, u32), &str, &str)> {
            let s = &graph.sites[site];
            let rest = s
                .bel
                .strip_prefix("SLICEL_")
                .or_else(|| s.bel.strip_prefix("SLICEM_"))?;
            let (index, sub) = rest.split_once('_')?;
            let prefix = &s.bel[..s.bel.len() - rest.len() + index.len()];
            Some((s.tile, prefix, sub))
        };
        let mut members: HashMap<SliceKey<'_>, Vec<(usize, &str)>> = HashMap::new();
        for site in 0..graph.sites.len() {
            if let (Some(instance), Some((tile, prefix, sub))) =
                (placement.instance_at(site), slice_of(site))
            {
                members
                    .entry((tile, prefix))
                    .or_default()
                    .push((instance, sub));
            }
        }
        let mut held: Vec<NodeId> = Vec::new();
        let mut fans: Vec<NodeId> = Vec::new();
        let mut seen: HashSet<NodeId> = HashSet::new();
        for (index, instance) in netlist.instances.iter().enumerate() {
            if instance.primitive != "CARRY4" {
                continue;
            }
            let Some(site) = placement.site_of(index) else {
                continue;
            };
            let Some((tile, prefix, _)) = slice_of(site) else {
                continue;
            };
            let others = members.get(&(tile, prefix)).map_or(&[][..], Vec::as_slice);
            for (lane, letter) in ['A', 'B', 'C', 'D'].into_iter().enumerate() {
                let role = format!("di{lane}");
                let signal_on = |role: &str| {
                    instance.pins.iter().any(|p| {
                        let pin = &netlist.pins[*p];
                        pin.role == role && pin.signal.is_some()
                    })
                };
                let unread = instance.pins.iter().any(|p| {
                    let pin = &netlist.pins[*p];
                    pin.role == role && pin.signal.is_none() && pin.constant == Some(Bit::X)
                });
                // `AX` is the carry in's too, when that is a signal.
                if !unread || (lane == 0 && signal_on("cyinit")) {
                    continue;
                }
                let Some(generate) = graph.sites[site].pin(&role) else {
                    continue;
                };
                // The bypass input: the generate's source with no bit of
                // its own, the mux's default.
                let Some(bypass) = graph
                    .incoming(generate)
                    .iter()
                    .find(|pip| graph.pip_bits(**pip).is_empty())
                    .map(|pip| graph.pip(*pip).from)
                else {
                    continue;
                };
                let chain = fixed_chain(graph, bypass);
                // Whether a flip-flop's data reaches it inside the slice
                // without the bypass input, asked of the wires from the pin
                // that drives it to its `D` and not of which cell drives it.
                // Anything else comes in on the bypass input. Another
                // flip-flop of the slice does: `analyser_fifo`'s Gray code
                // register, beside the pointer it is read from, found no way
                // in when a flip-flop of the slice counted as inside. And so
                // does this carry's sum or carry out of another lane, which
                // `<L>FFMUX` cannot select, and a table's output its lane's
                // flip-flop mux does not offer: counted as inside because the
                // cell was this carry, `h264_recon`'s sum of one lane read on
                // the lane below lost its only way in (`docs/fpga-xray.md`,
                // "A flip-flop beside a carry lane nothing reads").
                let fed_inside = |ff: usize, at: usize| {
                    let Some(d) = graph.sites[at].pin("d") else {
                        return false;
                    };
                    netlist.instances[ff].pins.iter().any(|p| {
                        let pin = &netlist.pins[*p];
                        let Some(driver) = pin
                            .signal
                            .filter(|_| pin.role == "d")
                            .and_then(|s| netlist.signals[s].driver)
                        else {
                            return false;
                        };
                        let driver = &netlist.pins[driver];
                        placement
                            .site_of(driver.instance)
                            .and_then(|from| graph.sites[from].pin(&driver.role))
                            .is_some_and(|from| reaches_inside(graph, tile, from, d, &chain))
                    })
                };
                let needed = others.iter().any(|(other, sub)| {
                    *other != index
                        && match netlist.instances[*other].kind.as_str() {
                            "lut" => false,
                            "ff" => {
                                sub.starts_with(letter)
                                    && !placement
                                        .site_of(*other)
                                        .is_some_and(|at| fed_inside(*other, at))
                            }
                            _ => true,
                        }
                });
                if needed {
                    continue;
                }
                for behind in chain {
                    if seen.insert(behind) {
                        held.push(behind);
                    }
                    for pip in graph.incoming(behind) {
                        if graph.pip_bits(*pip).is_empty() {
                            continue;
                        }
                        let fan = graph.pip(*pip).from;
                        let grounded = graph.incoming(fan).iter().any(|p| {
                            !graph.pip_bits(*p).is_empty()
                                && graph.wire(graph.pip(*p).from).name == "GND_WIRE"
                        });
                        if grounded && !fans.contains(&fan) {
                            fans.push(fan);
                        }
                    }
                }
            }
        }
        TieWires { fans, held }
    }

    /// The wires the ties of the carry generates left on a bypass input
    /// ([`super::tie_bypass_generates`]), and of the flip-flops whose data is
    /// a constant ([`super::tie_flip_flop_data`]), will hold, for the router to keep
    /// clear: the bypass input and every wire behind it with no switch
    /// between, `<L>X`, `BYP<n>` and `BYP_ALT<n>`, outright (`held`), and for a
    /// zero the ground fan that reaches `BYP_ALT<n>` (`fans`), as a block RAM's
    /// are. A signal through any of them would reach the generate, which the
    /// bitstream reads off `<L>X` with `<L>CY0` clear; and a one is that input
    /// undriven, reading `VCC_WIRE`, so nothing may drive it. Measured on
    /// Vivado's routes: `INT_L.GND_WIRE->>GFAN1`, `GFAN1->>BYP_ALT7`,
    /// `BYP_ALT7->>BYP_L7`, `CLBLL_L.CLBLL_BYP7->CLBLL_L_DX` for a zero on lane
    /// `D`, and `VCC_WIRE->>BYP_ALT2`, which has no bit, for a one on lane `C`
    /// (`docs/fpga-vivado-parity.md`, "A ground on the bypass input").
    #[must_use]
    pub fn bypass_tie_wires(
        &self,
        graph: &RoutingGraph,
        netlist: &Netlist,
        placement: &Placement,
    ) -> TieWires {
        let mut held: Vec<NodeId> = Vec::new();
        let mut fans: Vec<NodeId> = Vec::new();
        let mut seen: HashSet<NodeId> = HashSet::new();
        for (bypass, value, _) in bypass_ties(graph, netlist, placement) {
            for behind in fixed_chain(graph, bypass) {
                if seen.insert(behind) {
                    held.push(behind);
                }
                if value != Bit::Zero {
                    continue;
                }
                for pip in graph.incoming(behind) {
                    if graph.pip_bits(*pip).is_empty() {
                        continue;
                    }
                    let fan = graph.pip(*pip).from;
                    let grounded = graph.incoming(fan).iter().any(|p| {
                        !graph.pip_bits(*p).is_empty()
                            && graph.wire(graph.pip(*p).from).name == "GND_WIRE"
                    });
                    if grounded && !fans.contains(&fan) {
                        fans.push(fan);
                    }
                }
            }
        }
        TieWires { fans, held }
    }

    /// The wires every constant pin of the placed design is given, decided
    /// before anything is routed: each zero's ground and the way from it,
    /// each one's wires left undriven, for a block RAM's, a `DSP48E1`'s, a
    /// distributed RAM's, a shift register's and an IO or configuration
    /// cell's inputs, a `CARRY4` generate on a bypass input and a
    /// flip-flop's constant one. See [`TiePlan`].
    ///
    /// # Errors
    ///
    /// [`BlockRamError`] naming the cell and the pin that can be given no
    /// wires, with how many pins had theirs before it. Before routing: a
    /// placement whose constants cannot be tied is not routed at all.
    pub fn plan_ties(
        &self,
        design: &Design,
        module: ModuleId,
        graph: &RoutingGraph,
        netlist: &Netlist,
        placement: &Placement,
    ) -> Result<TiePlan, BlockRamError> {
        // Before routing, a signal that will have a route is one the router
        // takes up: something drives it and something reads it. An output
        // nothing reads has neither a route nor a reader, and a block RAM's
        // port is sized by which of its outputs do.
        // `configure_block_rams` holds this to the routes afterwards.
        let driven = |signal: usize| netlist.signals[signal].is_routable();
        let (report, ties, wants) = self.tie_constants(
            design,
            module,
            graph,
            netlist,
            placement,
            &driven,
            &HashSet::new(),
            None,
        )?;
        let mut zero: Vec<NodeId> = ties.zero.into_iter().collect();
        let mut one: Vec<NodeId> = ties.one.into_iter().collect();
        zero.sort_unstable();
        one.sort_unstable();
        Ok(TiePlan {
            pips: ties.pips,
            zero,
            one,
            wants,
            report,
        })
    }

    /// Configures every placed `RAMB18E1`: its mode features and a value
    /// on every input the
    /// design does not drive. Run after routing and after
    /// [`bitstream::generate`](crate::fpga::bitstream::generate), which has
    /// already written the contents.
    ///
    /// The values are `plan`'s, [`XrayFabric::plan_ties`] of the same
    /// placement, whose wires the router was told are taken
    /// ([`TiePlan::close`]): nothing of a tie is decided here. That the plan
    /// still holds — the same pins want the same constants now that the
    /// routes are known, and no route crosses a wire of it — is checked, and
    /// a failure of that check is a fault in this flow, said as one.
    ///
    /// See the module documentation for what each part rests on.
    ///
    /// # Errors
    ///
    /// [`BlockRamError`] for a mode [`mode_features`] does not describe, a
    /// feature the database has not got, a bit that falls outside its tile,
    /// or a plan that does not hold.
    #[allow(clippy::too_many_arguments)]
    pub fn configure_block_rams(
        &self,
        design: &Design,
        module: ModuleId,
        graph: &RoutingGraph,
        netlist: &Netlist,
        placement: &Placement,
        routing: &Routing,
        plan: &TiePlan,
        bits: &mut Bitstream,
    ) -> Result<BlockRamReport, BlockRamError> {
        let internal = |what: String| BlockRamError {
            instance: "the constants' wires".to_owned(),
            message: format!(
                "internal error: {what}. The wires of every constant pin are decided before \
                 routing and the router is told they are taken, so this is a fault in the flow \
                 and not in the design; please report it"
            ),
        };
        let routed = |signal: usize| routing.route(signal).is_some();
        let (mut report, ties, wants) = self.tie_constants(
            design,
            module,
            graph,
            netlist,
            placement,
            &routed,
            &HashSet::new(),
            Some(bits),
        )?;
        if wants != plan.wants || ties.pips != plan.pips {
            let moved = wants
                .iter()
                .find(|want| !plan.wants.contains(want))
                .or_else(|| plan.wants.iter().find(|want| !wants.contains(want)));
            return Err(internal(match moved {
                Some((_, instance, role, _)) => format!(
                    "the constant pins after routing are not the ones planned before it, \
                     `{instance}`'s `{role}` among them"
                ),
                None => "the ties made after routing are not the ones planned before it".to_owned(),
            }));
        }
        let taken: HashSet<NodeId> = plan.nodes().collect();
        if let Some(node) = routing
            .routes()
            .flat_map(|route| route.nodes.iter().copied())
            .find(|node| taken.contains(node))
        {
            return Err(internal(format!(
                "a route crosses `{}`, a wire kept for a constant",
                graph.wire(node).full_name()
            )));
        }
        for pip in &plan.pips {
            let tile = graph.pip(*pip).tile;
            for bit in graph.pip_bits(*pip) {
                bits.set(tile, *bit).map_err(|e| BlockRamError {
                    instance: graph.wire(graph.pip(*pip).to).full_name(),
                    message: e.to_string(),
                })?;
            }
        }
        report.tie_pips.clone_from(&plan.pips);
        Ok(report)
    }

    /// What [`XrayFabric::plan_ties`] and
    /// [`XrayFabric::configure_block_rams`] share: every constant pin's want
    /// and the ties that answer them, over the wires `used` leaves, with
    /// `routed` saying which signals reach their pins; and with `bits`, the
    /// block RAMs' and DSP blocks' own features written. The ties' pips are
    /// returned, not written.
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn tie_constants(
        &self,
        design: &Design,
        module: ModuleId,
        graph: &RoutingGraph,
        netlist: &Netlist,
        placement: &Placement,
        routed: &dyn Fn(usize) -> bool,
        used: &HashSet<NodeId>,
        mut bits: Option<&mut Bitstream>,
    ) -> Result<(BlockRamReport, Ties, Vec<Want>), BlockRamError> {
        let mut report = BlockRamReport::default();
        let Some(m) = design.modules.get(module) else {
            return Ok((report, Ties::default(), Vec::new()));
        };
        let mut ties = Ties::default();
        let mut wants: Vec<Want> = Vec::new();
        // The lookup tables' direct outputs of every slice nothing was placed
        // in, which read zero: the grounds of last resort, as Vivado's `GND`
        // net takes one where the interconnect's fans are spent
        // ([`tie_zero_over_slice`]).
        let empty_slice_outputs = empty_slice_outputs(graph, netlist, placement, used);

        for (index, instance) in netlist.instances.iter().enumerate() {
            if instance.primitive == super::dsp::DSP_PRIMITIVE {
                let fail = |message: String| BlockRamError {
                    instance: instance.name.clone(),
                    message,
                };
                let Some(site) = placement.site_of(index) else {
                    return Err(fail("it was not placed".to_owned()));
                };
                let site = &graph.sites[site];
                let cell = m.cells.get(instance.cell);
                let params = |name: &str| cell.and_then(|c| c.params.get(name)).cloned();
                if let Some(bits) = bits.as_deref_mut() {
                    report.dsp_features +=
                        self.configure_dsp(&params, instance, site, netlist, routed, bits)?;
                }
                report.dsps += 1;
                super::dsp::wants(&params, instance, site, netlist, routed, &mut wants)
                    .map_err(fail)?;
                continue;
            }
            if !is_block_ram(&instance.primitive) {
                if let Some(site) = placement.site_of(index) {
                    io_logic_wants(instance, &graph.sites[site], netlist, routed, &mut wants);
                    // A configuration primitive's open and tied inputs, as
                    // Vivado ties them: see `super::config`.
                    super::config::wants(instance, &graph.sites[site], netlist, &mut wants);
                    // A `BUFGCE`'s `I1`, as Vivado ties it: see `super::bufg`.
                    super::bufg::wants(instance, &graph.sites[site], netlist, &mut wants);
                    // A clock manager's open inputs, likewise: see `super::cmt`.
                    super::cmt::wants(instance, &graph.sites[site], netlist, &mut wants);
                }
                continue;
            }
            let fail = |message: String| BlockRamError {
                instance: instance.name.clone(),
                message,
            };
            let Some(site) = placement.site_of(index) else {
                return Err(fail("it was not placed".to_owned()));
            };
            let site = &graph.sites[site];
            let tile_type = self.arch.tile_types[site.tile_type].name.as_str();
            let Some(table) = self.block_ram.features.get(tile_type) else {
                return Err(fail(format!(
                    "it sits in a `{tile_type}` tile, which has no block RAM features"
                )));
            };

            let cell = m.cells.get(instance.cell);
            let own = |name: &str| cell.and_then(|c| c.params.get(name)).cloned();
            let params = site_params(&instance.primitive, &own);
            let model = self.block_ram.model;
            let held = held_by_inversion(model, &params, instance, netlist);
            let mut features = if super::fifo::is_fifo(&instance.primitive) {
                super::fifo::features(&instance.primitive, &own, &held).map_err(fail)?
            } else if instance.primitive == "RAMB36E1" {
                ramb36_features(&params, model, &held).map_err(fail)?
            } else {
                mode_features_in(&params, model, &held)
                    .map_err(fail)?
                    .into_iter()
                    .map(|feature| format!("{}.{feature}", site.bel))
                    .collect()
            };
            // The tile's FIFO flag offsets, which Vivado writes as zero (all
            // thirteen `Z` bits set) beside every block RAM it builds on the
            // lower half, the one a `FIFO18E1` would take, or on both
            // (`testdata/fpga/vivado/bram/`, every design), and not beside
            // one on the upper half alone (`ib_1024x18` on Reticle's
            // placement, `docs/fpga-vivado-parity.md`). None of them is a
            // FIFO and UG473 gives a RAM no use for the offsets, so this is
            // Vivado's habit followed, and harmless on that word.
            // Read 36 wide in `SDP` on the upper half, Vivado sets port A's
            // 18 beside it, which it does not on the lower (`b18_sdp36` on
            // its own placement, `RAMB18_Y0`, and on Reticle's, `RAMB18_Y1`),
            // and does on both halves of a `RAMB36E1` read 72 wide.
            let sdp = matches!(params("RAM_MODE"), Some(AttrValue::String(m)) if m == "SDP");
            let read36 = params("READ_WIDTH_A").and_then(|v| v.as_int()) == Some(36);
            if model == LutRamModel::Vivado && sdp && read36 && site.bel == "RAMB18_Y1" {
                features.push("RAMB18_Y1.READ_WIDTH_A_18".to_owned());
            }
            // A FIFO writes its own offsets: see `super::fifo::features`.
            let fifo = super::fifo::is_fifo(&instance.primitive);
            if model == LutRamModel::Vivado && site.bel != "RAMB18_Y1" && !fifo {
                for name in ["ZALMOST_EMPTY_OFFSET", "ZALMOST_FULL_OFFSET"] {
                    features.extend((0..13).map(|i| format!("{name}[{i}]")));
                }
            }
            for full in features {
                let Some(ones) = table.get(&full) else {
                    return Err(fail(format!("the database has no feature `{full}`")));
                };
                if let Some(bits) = bits.as_deref_mut() {
                    for bit in ones {
                        bits.set(site.tile, *bit).map_err(|e| fail(e.to_string()))?;
                    }
                }
                report.features += 1;
            }

            Self::instance_wants(
                self.block_ram.model,
                &params,
                instance,
                site,
                netlist,
                routed,
                &mut wants,
            )
            .map_err(fail)?;
            report.rams += 1;
        }

        // A distributed RAM's ties are counted apart: see
        // `BlockRamReport::lutram_ties`.
        let lutrams: HashSet<&str> = netlist
            .instances
            .iter()
            .filter(|i| super::lutram::is_lutram(&i.kind))
            .map(|i| i.name.as_str())
            .collect();
        // The ties that matter first, so that a fan wire the router left
        // free goes to a write enable before it goes to a data bit nobody
        // writes.
        wants.sort_by_key(|(want, ..)| {
            matches!(
                want,
                TiePolicy::Idle
                    | TiePolicy::ClockZero
                    | TiePolicy::OneOverMux
                    | TiePolicy::ClockZeroOverMux
            )
        });
        let total = wants.len();
        for (done, (want, instance, role, node)) in wants.iter().cloned().enumerate() {
            let fail = |message: String| BlockRamError {
                instance: instance.clone(),
                message: format!(
                    "{message} ({done} of the design's {total} such constant pin(s) had been \
                     given their wires before it)"
                ),
            };
            let vcc = &self.block_ram.vcc_defaults;
            let value = if matches!(want, TiePolicy::One | TiePolicy::OneOverMux) {
                Bit::One
            } else {
                Bit::Zero
            };
            let mut tied = match want {
                TiePolicy::OneOverMux => {
                    tie_one_over_mux(&self.arch, graph, vcc, used, &mut ties, node)
                }
                TiePolicy::ClockZeroOverMux => {
                    tie_zero_over_mux(&self.arch, graph, vcc, used, &mut ties, node).or_else(|_| {
                        tie_zero_over_slice(graph, used, &empty_slice_outputs, &mut ties, node)
                    })
                }
                _ => tie(&self.arch, graph, vcc, used, &mut ties, node, value),
            };
            if want == TiePolicy::ClockZero && tied.is_err() {
                tied = tie_over_bounce(graph, used, &mut ties, node);
            }
            match (tied, want) {
                (Ok(()), _) if lutrams.contains(instance.as_str()) => {
                    if value == Bit::One {
                        report.lutram_ties.1 += 1;
                    } else {
                        report.lutram_ties.0 += 1;
                    }
                }
                (Ok(()), TiePolicy::One | TiePolicy::OneOverMux) => report.ones += 1,
                (Ok(()), _) => report.zeros += 1,
                (
                    Err(_),
                    TiePolicy::Idle
                    | TiePolicy::ClockZero
                    | TiePolicy::OneOverMux
                    | TiePolicy::ClockZeroOverMux,
                ) => {
                    report.idle_left += 1;
                }
                (Err(message), _) => {
                    return Err(fail(format!("tying `{role}` to {value:?}: {message}")));
                }
            }
        }

        // And the carry generates left on a bypass input, over the same fans:
        // a zero is `GND_WIRE -> GFAN<k> -> BYP_ALT<n>`, and the rest of the
        // way to `<L>X` has no switch; a one is the input left undriven. See
        // `bypass_tie_wires`, which kept those wires clear of the routes.
        // A flip-flop's constant data is the same tie, and its data mux set to
        // the bypass input: see `xray::ffdata`.
        //
        // A zero whose fan carries a signal waits until every other is made,
        // and then takes an empty slice's table for its ground: see
        // `tie_zero_from_table`.
        let mut fanless: Vec<(NodeId, &str)> = Vec::new();
        for (bypass, value, mux) in bypass_ties(graph, netlist, placement) {
            let vcc = &self.block_ram.vcc_defaults;
            let what = if mux.is_some() {
                "a flip-flop's data"
            } else {
                "a carry generate"
            };
            match tie(&self.arch, graph, vcc, used, &mut ties, bypass, value) {
                Ok(()) => {}
                Err(_)
                    if value == Bit::Zero
                        && fixed_chain(graph, bypass)
                            .iter()
                            .all(|node| !used.contains(node) && !ties.one.contains(node)) =>
                {
                    fanless.push((bypass, what));
                }
                Err(message) => {
                    return Err(BlockRamError {
                        instance: graph.wire(bypass).full_name(),
                        message: format!("tying {what} to {value:?}: {message}"),
                    });
                }
            }
            let count = match (mux, value) {
                (Some(_), Bit::One) => &mut report.flip_flop_ties.1,
                (Some(_), _) => &mut report.flip_flop_ties.0,
                (None, Bit::One) => &mut report.bypass_ones,
                (None, _) => &mut report.bypass_zeros,
            };
            *count += 1;
            if let Some(mux) = mux
                && !ties.pips.contains(&mux)
            {
                ties.pips.push(mux);
            }
        }

        let table_grounds = if fanless.is_empty() {
            HashMap::new()
        } else {
            table_grounds(graph, used, &empty_slice_outputs)
        };
        for (bypass, what) in fanless {
            tie_zero_from_table(&self.arch, graph, used, &table_grounds, &mut ties, bypass)
                .map_err(|message| BlockRamError {
                    instance: graph.wire(bypass).full_name(),
                    message: format!(
                        "tying {what} to zero: the ground fan of its interconnect tile that \
                         reaches `{}` carries a signal (a reset or an enable on the global \
                         clock network enters a tile over one), {message}",
                        graph.wire(bypass).full_name()
                    ),
                })?;
            report.table_zeros += 1;
        }

        Ok((report, ties, wants))
    }
}

/// Each `CARRY4` generate tied on its lane's bypass input
/// ([`super::bypass_tie`]), as the bypass input's node and the constant: the
/// generate pin's one source with no bit of its own, `<L>X`, which `<L>CY0`
/// clear selects. And each flip-flop whose data is tied there
/// ([`super::flip_flop_tie`]), with the pip of its data mux that selects the
/// bypass input (`<L>FFMUX.<L>X`, `<L>5FFMUX.IN_B`), whose bits the tie sets
/// too.
fn bypass_ties(
    graph: &RoutingGraph,
    netlist: &Netlist,
    placement: &Placement,
) -> Vec<(NodeId, Bit, Option<PipId>)> {
    let mut out = Vec::new();
    for (index, instance) in netlist.instances.iter().enumerate() {
        let carry = instance.primitive == "CARRY4";
        if !carry && instance.kind != "ff" {
            continue;
        }
        let Some(site) = placement.site_of(index) else {
            continue;
        };
        for pin in &instance.pins {
            let value = if carry {
                super::bypass_tie(netlist, *pin)
            } else {
                super::flip_flop_tie(netlist, *pin)
            };
            let Some(value) = value else {
                continue;
            };
            let Some(sink) = graph.sites[site].pin(&netlist.pins[*pin].role) else {
                continue;
            };
            if !carry {
                if let Some((mux, bypass)) = super::ffdata::bypass_of(graph, sink) {
                    out.push((bypass, value, Some(mux)));
                }
                continue;
            }
            if let Some(bypass) = graph
                .incoming(sink)
                .iter()
                .find(|pip| graph.pip_bits(**pip).is_empty())
                .map(|pip| graph.pip(*pip).from)
            {
                out.push((bypass, value, None));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fpga::arch::{PipDecl, TileType, WireDecl, WireRef};

    /// **A held wire is closed outright and keeps its base; a fan is closed
    /// by a million, as before; and nothing is grown that has nothing to
    /// hold.** The Vivado model's 32,630 tied wires on the Husky Plus, put
    /// through the fans' million, made a delay 5,000 times dearer than the
    /// fabric's wires say and the route did not converge
    /// (`docs/fpga-vivado-parity.md`).
    ///
    /// What it would catch: the held wires given the million again (which no
    /// fixture's build notices: they route either way), a held wire left
    /// open, a fan closed by `closed` instead (which would change every
    /// legacy build), and a design with no tie handed options of the graph's
    /// length. What it would not catch: the wrong wires named, which the
    /// block RAM and FIFO fixtures' builds are for.
    #[test]
    fn held_wires_are_closed_outright_and_fans_by_a_million() {
        let ties = TieWires {
            fans: vec![1, 3],
            held: vec![2, 3],
        };
        let (mut base, mut network, mut closed) = (Vec::new(), Vec::new(), Vec::new());
        ties.close(5, &mut base, &mut network, &mut closed);
        assert_eq!(closed, [false, false, true, true, false]);
        assert_eq!(network, [false, true, false, false, false]);
        assert_eq!(base, [1.0, 1.0e6, 1.0, 1.0, 1.0]);

        let fans = TieWires {
            fans: vec![1],
            held: Vec::new(),
        };
        let (mut base, mut network, mut closed) = (Vec::new(), Vec::new(), Vec::new());
        fans.close(3, &mut base, &mut network, &mut closed);
        assert!(
            closed.is_empty(),
            "a legacy build's options grew a closed list"
        );
        assert_eq!(base, [1.0, 1.0e6, 1.0]);

        let (mut base, mut network, mut closed) = (Vec::new(), Vec::new(), Vec::new());
        TieWires::default().close(3, &mut base, &mut network, &mut closed);
        assert!(base.is_empty() && network.is_empty() && closed.is_empty());
    }

    #[test]
    fn the_lower_half_is_the_fifo18_wires_and_the_ports_follow_nextpnr() {
        let pins = bel_pins("BRAM_L", "RAMB18_Y0");
        let wire = |role: &str| -> Vec<&str> {
            pins.iter()
                .filter(|(r, _)| r == role)
                .map(|(_, w)| w.as_str())
                .collect()
        };
        assert_eq!(wire("p0_addr0"), ["BRAM_FIFO18_ADDRARDADDR0"]);
        assert_eq!(wire("p0_addr13"), ["BRAM_FIFO18_ADDRARDADDR13"]);
        assert_eq!(wire("p0_dout15"), ["BRAM_FIFO18_DOADO15"]);
        assert_eq!(wire("p1_din3"), ["BRAM_FIFO18_DIBDI3"]);
        assert_eq!(wire("p0_clk"), ["BRAM_FIFO18_CLKARDCLK"]);
        assert_eq!(wire("p1_en"), ["BRAM_FIFO18_ENBWREN"]);
        assert_eq!(wire("p0_rst"), ["BRAM_FIFO18_RSTRAMARSTRAM"]);
        assert_eq!(wire("p0_we0"), ["BRAM_FIFO18_WEA0", "BRAM_FIFO18_WEA1"]);
        assert_eq!(wire("p0_we1"), ["BRAM_FIFO18_WEA2", "BRAM_FIFO18_WEA3"]);
        assert_eq!(wire("p1_we3"), ["BRAM_FIFO18_WEBWE3"]);
        assert_eq!(wire("tie_p1_we7"), ["BRAM_FIFO18_WEBWE7"]);
        assert_eq!(
            bel_pins("BRAM_R", "RAMB18_Y1")
                .iter()
                .find(|(r, _)| r == "p1_addr2")
                .unwrap()
                .1,
            "BRAM_RAMB18_ADDRBWRADDR2"
        );
        assert!(bel_pins("CLBLL_L", "RAMB18_Y0").is_empty());
        assert!(bel_pins("BRAM_L", "RAMB36").is_empty());
    }

    /// Would catch a policy that left a write enable or the idle port's
    /// enable at the fabric's one; would not catch a wrong *wire* behind
    /// a role, which the test above and the real database do.
    #[test]
    fn what_an_unconnected_input_is_made_to_read() {
        for role in [
            "p0_we0",
            "p1_we3",
            "p0_rst",
            "tie_p0_rstreg",
            "p1_en",
            "p1_addr9",
        ] {
            assert_eq!(tie_policy(role), TiePolicy::Zero, "{role}");
        }
        // A data bit, a parity bit — and `WEBWE[7:4]`, the only tie-only
        // write enables there are, which `TDP` does not use. A write
        // enable the netlist *does* map a port onto stays `Zero`, which is
        // the pair of assertions that matter here.
        for role in ["p0_din2", "p1_dinp1", "tie_p1_we4", "tie_p1_we7"] {
            assert_eq!(tie_policy(role), TiePolicy::Idle, "{role}");
        }
        assert_eq!(tie_policy("tie_p0_addrtie1"), TiePolicy::One);
        assert_eq!(tie_policy("p0_clk"), TiePolicy::Leave);
        assert_eq!(tie_policy("tie_p1_regce"), TiePolicy::Leave);
        assert!(is_output("p0_dout7"));
        assert!(!is_output("p0_din7"));
        // The parity pins are roles of their own since the 18- and 9-bit
        // modes carry data on them.
        assert!(is_output("p1_doutp1"));
        assert!(!is_output("p1_dinp1"));
    }

    /// Which address bits a width mode leaves unread, which is what stops
    /// a contended ground fan failing a build over one.
    ///
    /// What this would catch: a width whose low bit count is wrong, and a
    /// role name parsed as the wrong port. What it would **not** catch:
    /// that the Xilinx library really does ignore those bits — that is
    /// quoted, and `src/fpga/devices/xc7.dev`'s `addr N` clauses quote the
    /// same thing from the other side.
    #[test]
    fn an_address_bit_below_the_width_modes_range_is_unread() {
        let wide = params(&[
            ("READ_WIDTH_A", AttrValue::Int(18)),
            ("WRITE_WIDTH_A", AttrValue::Int(18)),
            ("READ_WIDTH_B", AttrValue::Int(9)),
            ("WRITE_WIDTH_B", AttrValue::Int(9)),
        ]);
        // 18 bits reads `ADDRARDADDR[13:4]`, so 0..3 are unread and 4 is
        // the first bit that matters.
        for bit in 0..4 {
            assert!(unused_address_bit(&format!("p0_addr{bit}"), &wide), "{bit}");
        }
        for bit in 4..14 {
            assert!(
                !unused_address_bit(&format!("p0_addr{bit}"), &wide),
                "{bit}"
            );
        }
        // 9 bits reads one bit further down.
        assert!(unused_address_bit("p1_addr2", &wide));
        assert!(!unused_address_bit("p1_addr3", &wide));
        // Nothing but an address bit, and nothing but the two ports.
        for role in ["p0_we0", "p0_din0", "p0_clk", "tie_p0_addrtie1", "p2_addr0"] {
            assert!(!unused_address_bit(role, &wide), "{role}");
        }
        // A port read at 18 bits and written at 1 reads all fourteen: the
        // narrowest use of either direction decides, which claims the
        // fewest unread bits and is the conservative answer.
        let mixed = params(&[
            ("READ_WIDTH_A", AttrValue::Int(18)),
            ("WRITE_WIDTH_A", AttrValue::Int(1)),
        ]);
        assert!(!unused_address_bit("p0_addr0", &mixed));
        // A port with no width at all is a port this says nothing about.
        let none = params(&[]);
        assert!(!unused_address_bit("p0_addr0", &none));
    }

    /// What this would catch: a write width with the wrong data or parity
    /// count, a parity role parsed as a data bit or the other way round,
    /// the read width deciding instead of the write width, and an unread
    /// bit called idle when the widths differ. What it would **not** catch:
    /// that the block really ignores those bits — that is UG473, quoted —
    /// or a `read` set built wrongly from the netlist, which
    /// `ssd1306_console.v` building at `--place-effort 3` is the check on.
    #[test]
    fn a_data_bit_nothing_stores_or_reads_is_idle() {
        let all_read: HashSet<u32> = (0..16).collect();
        let mixed_list = [
            ("WRITE_WIDTH_A", AttrValue::Int(18)),
            ("READ_WIDTH_B", AttrValue::Int(18)),
            ("WRITE_WIDTH_B", AttrValue::Int(9)),
        ];
        let mixed = params(&mixed_list);
        // 18 bits stores all sixteen data bits and both parity bits.
        for bit in 0..16 {
            assert!(
                !unused_data_bit(&format!("p0_din{bit}"), &mixed, &all_read),
                "{bit}"
            );
        }
        assert!(!unused_data_bit("p0_dinp1", &mixed, &all_read));
        // 9 bits stores `DI[7:0]` and `DIP[0]`; the read width is 18 and
        // does not decide.
        assert!(!unused_data_bit("p1_din7", &mixed, &all_read));
        for bit in 8..16 {
            assert!(
                unused_data_bit(&format!("p1_din{bit}"), &mixed, &all_read),
                "{bit}"
            );
        }
        assert!(!unused_data_bit("p1_dinp0", &mixed, &all_read));
        assert!(unused_data_bit("p1_dinp1", &mixed, &all_read));
        // Mixed widths: an unread bit inside the write width is not
        // claimed, because bit `i` in is not bit `i` out.
        assert!(!unused_data_bit("p0_din13", &mixed, &HashSet::new()));
        // Nothing but a data bit, and nothing but the two ports.
        for role in ["p1_addr0", "p1_we0", "tie_p1_we4", "p1_clk", "p2_din9"] {
            assert!(!unused_data_bit(role, &mixed, &all_read), "{role}");
        }
        // A port with no write width is a port this says nothing about.
        assert!(!unused_data_bit("p0_din15", &params(&[]), &HashSet::new()));

        // The shape that failed a build: a 1024x8 memory in the 16-bit
        // mode, written on port B with `{8'b0, data}` and read on port A's
        // low eight bits. `p1_din13` is stored and never read.
        let sixteen_list = [
            ("READ_WIDTH_A", AttrValue::Int(18)),
            ("WRITE_WIDTH_A", AttrValue::Int(18)),
            ("READ_WIDTH_B", AttrValue::Int(18)),
            ("WRITE_WIDTH_B", AttrValue::Int(18)),
        ];
        let sixteen = params(&sixteen_list);
        let low_byte: HashSet<u32> = (0..8).collect();
        assert!(unused_data_bit("p1_din13", &sixteen, &low_byte));
        assert!(unused_data_bit("p0_din8", &sixteen, &low_byte));
        assert!(!unused_data_bit("p1_din7", &sixteen, &low_byte));
        assert!(!unused_data_bit("p1_din13", &sixteen, &all_read));
    }

    fn params<'a>(list: &'a [(&'a str, AttrValue)]) -> impl Fn(&str) -> Option<AttrValue> + 'a {
        move |name| {
            list.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.clone())
        }
    }

    /// The 16-bit read-only shape the mapper writes. Would catch a width
    /// written for the wrong port, `ZINIT` written the right way up (it is
    /// inverted) or in nextpnr's order (it is reversed), or a `ZINV`
    /// missing; would not catch a feature Vivado sets that nothing here
    /// knows of, which `tests/fpga_xray_bram_vivado.rs` holds against its
    /// bitstreams.
    #[test]
    fn a_sixteen_bit_block_turns_on_what_vivado_writes() {
        let list = [
            ("READ_WIDTH_A", AttrValue::Int(18)),
            ("WRITE_WIDTH_A", AttrValue::Int(18)),
            ("READ_WIDTH_B", AttrValue::Int(18)),
            ("WRITE_WIDTH_B", AttrValue::Int(18)),
            ("RAM_MODE", AttrValue::String("TDP".to_owned())),
            ("DOA_REG", AttrValue::Int(0)),
        ];
        let features = mode_features(&params(&list)).unwrap();
        for name in [
            "IN_USE",
            "READ_WIDTH_A_18",
            "WRITE_WIDTH_B_18",
            "ZINV_CLKARDCLK",
            "ZINV_RSTREGB",
            "ZINIT_A[0]",
            "ZINIT_B[17]",
            "ZSRVAL_A[5]",
        ] {
            assert!(features.iter().any(|f| f == name), "{name} missing");
        }
        assert!(!features.iter().any(|f| f == "DOA_REG"));
        assert!(!features.iter().any(|f| f.starts_with("WRITE_MODE")));
        assert_eq!(features.len(), 1 + 4 + 10 + 4 * 18);

        // `INIT_A` bit 0 is `ZINIT_A[17]`: the register's top bit first, as
        // Vivado wrote `b18_srval`'s values.
        let inverted = [
            ("IS_CLKARDCLK_INVERTED", AttrValue::Int(1)),
            ("INIT_A", AttrValue::Int(1)),
            ("WRITE_MODE_A", AttrValue::String("READ_FIRST".to_owned())),
        ];
        let features = mode_features(&params(&inverted)).unwrap();
        assert!(!features.iter().any(|f| f == "ZINV_CLKARDCLK"));
        assert!(!features.iter().any(|f| f == "ZINIT_A[17]"));
        assert!(features.iter().any(|f| f == "ZINIT_A[0]"));
        assert!(features.iter().any(|f| f == "ZINIT_A[16]"));
        assert!(features.iter().any(|f| f == "WRITE_MODE_A_READ_FIRST"));
        assert!(!features.iter().any(|f| f.starts_with("READ_WIDTH")));

        // The Vivado model: an output register's clock inverter only beside
        // the register, which the legacy model sets always.
        let vivado = mode_features_in(&params(&list), LutRamModel::Vivado, &[]).unwrap();
        assert!(!vivado.iter().any(|f| f.starts_with("ZINV_REGCLK")));
        assert_eq!(vivado.len(), 1 + 4 + 8 + 4 * 18);
        let registered = [("DOB_REG", AttrValue::Int(1))];
        let vivado = mode_features_in(&params(&registered), LutRamModel::Vivado, &[]).unwrap();
        assert!(vivado.iter().any(|f| f == "ZINV_REGCLKB"));
        assert!(!vivado.iter().any(|f| f == "ZINV_REGCLKARDRCLK"));
        // A reset held through its inverter has no `ZINV`.
        let held = mode_features_in(&params(&list), LutRamModel::Vivado, &["RSTRAMB"]).unwrap();
        assert!(!held.iter().any(|f| f == "ZINV_RSTRAMB"));
        assert!(held.iter().any(|f| f == "ZINV_RSTRAMARSTRAM"));

        // `SDP` 36 wide, as Vivado wrote `b18_sdp36`, with `WRITE_FIRST`
        // its `NO_CHANGE`.
        let sdp = [
            ("RAM_MODE", AttrValue::String("SDP".to_owned())),
            ("READ_WIDTH_A", AttrValue::Int(36)),
            ("WRITE_WIDTH_B", AttrValue::Int(36)),
        ];
        let features = mode_features(&params(&sdp)).unwrap();
        for name in [
            "SDP_READ_WIDTH_36",
            "SDP_WRITE_WIDTH_36",
            "READ_WIDTH_B_18",
            "WRITE_WIDTH_A_18",
            "WRITE_WIDTH_B_18",
            "WRITE_MODE_A_NO_CHANGE",
            "WRITE_MODE_B_NO_CHANGE",
        ] {
            assert!(features.iter().any(|f| f == name), "{name} missing");
        }
        assert!(!features.iter().any(|f| f == "READ_WIDTH_A_18"));
        let ecc = [("RAM_MODE", AttrValue::String("ECC".to_owned()))];
        assert!(mode_features(&params(&ecc)).unwrap_err().contains("SDP"));
        let wide = [("READ_WIDTH_A", AttrValue::Int(36))];
        assert!(mode_features(&params(&wide)).is_err());
    }

    /// **A cascade's one feature is the lower block's**: `RAM_EXTENSION_<x>`
    /// `LOWER` sets `RAMB36.RAM_EXTENSION_<x>_LOWER` and `UPPER` nothing, as
    /// Vivado's bitstreams of `b36_cascade` and `memarr/sdp_65536x1` decode; a
    /// port not cascaded nothing; and a cascaded port not one bit wide, or a
    /// value Vivado's model does not have, is refused. Would catch the feature
    /// on the upper block, on both, on neither, or a wide port cascaded.
    #[test]
    fn a_cascade_sets_the_lower_blocks_extension() {
        let one = |extension: &str| {
            [
                ("READ_WIDTH_A", AttrValue::Int(1)),
                ("WRITE_WIDTH_A", AttrValue::Int(1)),
                ("READ_WIDTH_B", AttrValue::Int(1)),
                ("WRITE_WIDTH_B", AttrValue::Int(1)),
                ("RAM_EXTENSION_A", AttrValue::String(extension.to_owned())),
            ]
        };
        let cascade = |f: &[String]| -> Vec<String> {
            f.iter()
                .filter(|f| f.contains("EXTENSION"))
                .cloned()
                .collect()
        };
        let lower = ramb36_features(&params(&one("LOWER")), LutRamModel::Vivado, &[]).unwrap();
        assert_eq!(cascade(&lower), ["RAMB36.RAM_EXTENSION_A_LOWER"]);
        for value in ["UPPER", "NONE"] {
            let f = ramb36_features(&params(&one(value)), LutRamModel::Vivado, &[]).unwrap();
            assert!(cascade(&f).is_empty(), "{value}");
        }
        assert!(ramb36_features(&params(&one("MIDDLE")), LutRamModel::Vivado, &[]).is_err());
        let mut wide = one("LOWER");
        wide[0].1 = AttrValue::Int(2);
        assert!(ramb36_features(&params(&wide), LutRamModel::Vivado, &[]).is_err());
    }

    /// A `RAMB36E1`'s features are its halves', each half as wide, a word's
    /// even bits the lower's: what Vivado wrote for `b36_w9` and
    /// `b36_srval`. Would catch a width halved wrongly, `BRAM36_*_1`
    /// missing, an initial value split by halves rather than by bits; the
    /// bitstreams themselves are `tests/fpga_xray_bram_vivado.rs`'s.
    #[test]
    fn a_36_kbit_block_is_its_halves() {
        let nine = [
            ("READ_WIDTH_A", AttrValue::Int(9)),
            ("WRITE_WIDTH_A", AttrValue::Int(9)),
            ("READ_WIDTH_B", AttrValue::Int(36)),
            ("WRITE_WIDTH_B", AttrValue::Int(36)),
            // Bit 0 to the lower half's bit 0, bit 1 to the upper's.
            ("INIT_A", AttrValue::Int(0b10)),
        ];
        let features = ramb36_features(&params(&nine), LutRamModel::Vivado, &[]).unwrap();
        for name in [
            "RAMB36.BRAM36_READ_WIDTH_A_1",
            "RAMB36.BRAM36_WRITE_WIDTH_A_1",
            "RAMB18_Y0.READ_WIDTH_A_4",
            "RAMB18_Y1.WRITE_WIDTH_A_4",
            "RAMB18_Y0.READ_WIDTH_B_18",
            "RAMB18_Y0.ZINIT_A[17]",
        ] {
            assert!(features.iter().any(|f| f == name), "{name} missing");
        }
        assert!(!features.iter().any(|f| f == "RAMB36.BRAM36_READ_WIDTH_B_1"));
        assert!(!features.iter().any(|f| f == "RAMB18_Y1.ZINIT_A[17]"));
        let sdp = [
            ("RAM_MODE", AttrValue::String("SDP".to_owned())),
            ("READ_WIDTH_A", AttrValue::Int(72)),
            ("WRITE_WIDTH_B", AttrValue::Int(72)),
        ];
        let features = ramb36_features(&params(&sdp), LutRamModel::Vivado, &[]).unwrap();
        for half in ["RAMB18_Y0", "RAMB18_Y1"] {
            for name in ["SDP_READ_WIDTH_36", "SDP_WRITE_WIDTH_36", "READ_WIDTH_A_18"] {
                let name = format!("{half}.{name}");
                assert!(features.contains(&name), "{name} missing");
            }
        }
        // The contents: bit `k` of a half is bit `2k` or `2k + 1` of the
        // whole.
        let at = |half: &str, name: &str, index: u32| ramb36_param_of(half, name, index);
        assert_eq!(
            at("RAMB18_Y0", "INIT_00", 0),
            Some(("INIT_00".to_owned(), 0))
        );
        assert_eq!(
            at("RAMB18_Y1", "INIT_00", 0),
            Some(("INIT_00".to_owned(), 1))
        );
        assert_eq!(
            at("RAMB18_Y0", "INIT_00", 128),
            Some(("INIT_01".to_owned(), 0))
        );
        assert_eq!(
            at("RAMB18_Y1", "INIT_3F", 255),
            Some(("INIT_7F".to_owned(), 255))
        );
        assert_eq!(
            at("RAMB18_Y1", "INITP_07", 255),
            Some(("INITP_0F".to_owned(), 255))
        );
        assert_eq!(at("RAMB18_Y0", "INIT_A", 0), None);
    }

    /// Which cell bit each write-enable pin carries, as Vivado wired them.
    /// Would catch a lane order changed or a held-low lane driven; would not
    /// catch Vivado's report being wrong about its own sites.
    #[test]
    fn a_write_enable_reaches_the_pins_vivado_gave_it() {
        let widths = |a: i64, b: i64, mode: &str| {
            vec![
                ("WRITE_WIDTH_A", AttrValue::Int(a)),
                ("WRITE_WIDTH_B", AttrValue::Int(b)),
                ("RAM_MODE", AttrValue::String(mode.to_owned())),
            ]
        };
        let lanes = |primitive: &str, port: usize, list: &[(&str, AttrValue)]| {
            write_enable_lanes(primitive, port, &params(list))
        };
        let (s, n) = (Some, None::<u32>);
        let tdp18 = widths(18, 18, "TDP");
        assert_eq!(lanes("RAMB18E1", 0, &tdp18), [s(0), s(0), s(1), s(1)]);
        assert_eq!(
            lanes("RAMB18E1", 1, &tdp18),
            [s(0), s(0), s(1), s(1), n, n, n, n]
        );
        let tdp9 = widths(9, 9, "TDP");
        assert_eq!(lanes("RAMB18E1", 0, &tdp9), [s(0); 4]);
        let sdp = widths(0, 36, "SDP");
        assert_eq!(lanes("RAMB18E1", 0, &sdp), [n; 4]);
        assert_eq!(
            lanes("RAMB18E1", 1, &sdp),
            [s(0), s(0), s(1), s(1), s(2), s(2), s(3), s(3)]
        );
        let b36 = widths(18, 36, "TDP");
        assert_eq!(
            lanes("RAMB36E1", 0, &b36),
            [s(0), s(1), s(0), s(1), s(0), s(1), s(0), s(1)]
        );
        let b = lanes("RAMB36E1", 1, &b36);
        assert_eq!(b[..4], [s(0), s(1), s(2), s(3)]);
        assert_eq!(b[4..8], [n; 4]);
        assert_eq!(b[8..12], [s(0), s(1), s(2), s(3)]);
        let sdp72 = widths(0, 72, "SDP");
        let b = lanes("RAMB36E1", 1, &sdp72);
        assert_eq!(b[7], s(7));
        assert_eq!(b[15], s(7));
        // A port of width 0, the library's default, holds every enable low,
        // as Vivado does on the `RAMB18E1` probe; until 2026-11-20 it was read
        // as nine or less, and the cell's bit 0 reached all four pins.
        let none = widths(0, 0, "TDP");
        assert_eq!(lanes("RAMB18E1", 0, &none), [n; 4]);
        assert_eq!(lanes("RAMB18E1", 1, &none), [n; 8]);
        assert_eq!(lanes("RAMB36E1", 1, &none), [n; 16]);
    }

    /// A `RAMB36E1` port of width 0 gives its parity bits 0 and 1 no pin, as
    /// one of width 1, 2 or 4 does, and its other data bits their own: Vivado's
    /// routes of the `RAMB36E1` probe on this flow's placement (2026-11-20)
    /// left those two as partial antennas when they were wired. Would catch
    /// width 0 read as a width that keeps them.
    #[test]
    fn a_ramb36_port_of_width_0_drops_two_parity_bits() {
        assert!(ramb36_input_roles(0, "p1_dinp0").is_empty());
        assert!(ramb36_input_roles(0, "p1_dinp1").is_empty());
        assert_eq!(ramb36_input_roles(0, "p1_dinp2"), ["p1_dinp2"]);
        assert_eq!(ramb36_input_roles(0, "p1_din0"), ["p1_din0"]);
        assert_eq!(ramb36_input_roles(36, "p1_dinp0"), ["p1_dinp0"]);
    }

    /// One tile shaped like an interconnect tile beside a block RAM pin:
    /// `GND_WIRE -> GFAN0 -> IMUX0 -> PIN` (the last hop free), plus a
    /// second pin behind a `VCC_WIRE` default and a third behind a wire
    /// with no default and no ground path.
    fn tiny() -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "xc7", 1, 1);
        let mut t = TileType::new("INT_L", "INT_L", 1, 8);
        for w in [
            "GND_WIRE", "GFAN0", "IMUX0", "PIN", "IMUX1", "PIN1", "CTRL9", "PIN2",
        ] {
            t.wires.push(WireDecl {
                name: w.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        let pip = |from: &str, to: &str, bits: Vec<ConfigBit>| PipDecl {
            from: WireRef::local(from),
            to: WireRef::local(to),
            bits,
        };
        t.pips
            .push(pip("GND_WIRE", "GFAN0", vec![ConfigBit::new(0, 1)]));
        t.pips
            .push(pip("GFAN0", "IMUX0", vec![ConfigBit::new(0, 2)]));
        t.pips.push(pip("IMUX0", "PIN", vec![]));
        t.pips.push(pip("IMUX1", "PIN1", vec![]));
        t.pips.push(pip("CTRL9", "PIN2", vec![]));
        arch.tile_types.push(t);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();
        (arch, graph)
    }

    fn node(graph: &RoutingGraph, name: &str) -> NodeId {
        let index = graph.nodes.iter().position(|w| w.name == name).unwrap();
        NodeId::try_from(index).unwrap()
    }

    /// Would catch a tie that sets no ground hop, takes a fan wire a
    /// signal uses, or accepts a one with no default behind it; would not
    /// catch a database whose `default` lines are wrong about silicon.
    #[test]
    fn a_zero_is_made_from_ground_and_a_one_is_a_checked_default() {
        let (arch, graph) = tiny();
        let vcc: BTreeMap<String, BTreeSet<String>> =
            BTreeMap::from([("INT_L".to_owned(), BTreeSet::from(["IMUX1".to_owned()]))]);
        let mut ties = Ties::default();
        let used = HashSet::new();
        tie(
            &arch,
            &graph,
            &vcc,
            &used,
            &mut ties,
            node(&graph, "PIN"),
            Bit::Zero,
        )
        .unwrap();
        assert_eq!(ties.pips.len(), 2, "ground hop and fan hop");
        tie(
            &arch,
            &graph,
            &vcc,
            &used,
            &mut ties,
            node(&graph, "PIN1"),
            Bit::One,
        )
        .unwrap();
        assert_eq!(ties.pips.len(), 2, "a one costs no pip");
        let err = tie(
            &arch,
            &graph,
            &vcc,
            &used,
            &mut ties,
            node(&graph, "PIN2"),
            Bit::One,
        )
        .unwrap_err();
        assert!(err.contains("defaults to VCC_WIRE"), "{err}");
        let err = tie(
            &arch,
            &graph,
            &vcc,
            &used,
            &mut ties,
            node(&graph, "PIN2"),
            Bit::Zero,
        )
        .unwrap_err();
        assert!(err.contains("GND_WIRE"), "{err}");

        // A fan wire a routed signal holds is not taken.
        let mut fresh = Ties::default();
        let busy = HashSet::from([node(&graph, "GFAN0")]);
        assert!(
            tie(
                &arch,
                &graph,
                &vcc,
                &busy,
                &mut fresh,
                node(&graph, "PIN"),
                Bit::Zero
            )
            .is_err()
        );
    }

    /// **A plan's wires are closed to every signal, and a plan with none
    /// grows nothing.** Would catch a wire of a tie left open to the router,
    /// which is what lets a route take what a tie was given; the flow's own
    /// check after routing would then stop the build as a fault of the flow.
    #[test]
    fn a_plans_wires_are_closed_outright() {
        let plan = TiePlan {
            zero: vec![1, 4],
            one: vec![2],
            ..TiePlan::default()
        };
        let mut closed = Vec::new();
        plan.close(6, &mut closed);
        assert_eq!(closed, [false, true, true, false, true, false]);
        let mut nodes: Vec<NodeId> = plan.nodes().collect();
        nodes.sort_unstable();
        assert_eq!(nodes, [1, 2, 4]);

        let mut closed = Vec::new();
        TiePlan::default().close(6, &mut closed);
        assert!(
            closed.is_empty(),
            "a design with no constant pin grew a list"
        );
    }

    /// One interconnect tile's worth of a slice's bypass input and what
    /// reaches it: `GND_WIRE -> GFAN0 -> BYP_ALT0`, with `BYP_L0` and `AX`
    /// behind it unswitched; a table's output `TBL_A` onto `LOGIC_OUTS12`
    /// (no switch), `LOGIC_OUTS12 -> NL1BEG2 -> BYP_ALT0`; and a second
    /// table, `TBL_B` onto `LOGIC_OUTS13`, whose only way is over a cell's
    /// input, `LOGIC_OUTS13 -> IMUX5 -> BYP_ALT0`.
    fn bypass() -> (Arch, RoutingGraph) {
        let mut arch = Arch::new("t", "xc7", 1, 1);
        let mut t = TileType::new("INT_L", "INT_L", 1, 16);
        for w in [
            "GND_WIRE",
            "GFAN0",
            "BYP_ALT0",
            "BYP_L0",
            "AX",
            "TBL_A",
            "LOGIC_OUTS12",
            "NL1BEG2",
            "TBL_B",
            "LOGIC_OUTS13",
            "IMUX5",
        ] {
            t.wires.push(WireDecl {
                name: w.to_owned(),
                dx: 0,
                dy: 0,
            });
        }
        let pip = |from: &str, to: &str, bit: Option<u32>| PipDecl {
            from: WireRef::local(from),
            to: WireRef::local(to),
            bits: bit.map(|b| ConfigBit::new(0, b)).into_iter().collect(),
        };
        for (from, to, bit) in [
            ("GND_WIRE", "GFAN0", Some(1)),
            ("GFAN0", "BYP_ALT0", Some(2)),
            ("BYP_ALT0", "BYP_L0", None),
            ("BYP_L0", "AX", None),
            ("TBL_A", "LOGIC_OUTS12", None),
            ("LOGIC_OUTS12", "NL1BEG2", Some(3)),
            ("NL1BEG2", "BYP_ALT0", Some(4)),
            ("TBL_B", "LOGIC_OUTS13", None),
            ("LOGIC_OUTS13", "IMUX5", Some(5)),
            ("IMUX5", "BYP_ALT0", Some(6)),
        ] {
            t.pips.push(pip(from, to, bit));
        }
        arch.tile_types.push(t);
        arch.set_tile(0, 0, 0);
        let graph = arch.build_graph();
        (arch, graph)
    }

    /// **A bypass input whose ground fan carries a signal takes its zero
    /// from an empty slice's table, over free wires that are no cell's
    /// input.** With `GFAN0` routed over, [`tie`] has no ground for `AX`,
    /// which until 2026-12-12 stopped the build; [`tie_zero_from_table`]
    /// switches on `LOGIC_OUTS12 -> NL1BEG2 -> BYP_ALT0` from `TBL_A`, and
    /// holds every wire of that way at zero. With `NL1BEG2` routed over as
    /// well, the only way left is `TBL_B`'s over `IMUX5`, a cell's input,
    /// and it is refused; and with no empty table there is none.
    ///
    /// Would catch the tie from a table lost or its pips not recorded
    /// (their bits would go unset, and the zero read one), a way over a
    /// routed wire, and a way over a cell's input. Would not catch a table
    /// taken for empty that is not, which is `empty_slice_outputs`' to say
    /// and the decode's to find, nor what the part does.
    #[test]
    fn a_bypass_zero_with_no_fan_comes_from_an_empty_table() {
        let (arch, graph) = bypass();
        let vcc: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let at = |name: &str| node(&graph, name);
        let empty: HashSet<NodeId> = HashSet::from([at("TBL_A"), at("TBL_B")]);

        // The fan free: the tie as it always was.
        let mut ties = Ties::default();
        let free = HashSet::new();
        tie(&arch, &graph, &vcc, &free, &mut ties, at("AX"), Bit::Zero).unwrap();
        assert_eq!(ties.pips.len(), 2, "ground hop and fan hop");

        // The fan taken: no ground by the fan, one from the table.
        let used = HashSet::from([at("GFAN0")]);
        let mut ties = Ties::default();
        let err = tie(&arch, &graph, &vcc, &used, &mut ties, at("AX"), Bit::Zero).unwrap_err();
        assert!(err.contains("no free GND_WIRE path"), "{err}");
        let grounds = table_grounds(&graph, &used, &empty);
        assert!(grounds.contains_key(&at("LOGIC_OUTS12")), "{grounds:?}");
        tie_zero_from_table(&arch, &graph, &used, &grounds, &mut ties, at("AX")).unwrap();
        let switched: Vec<(String, String)> = ties
            .pips
            .iter()
            .map(|p| {
                let pip = graph.pip(*p);
                (
                    graph.wire(pip.from).name.clone(),
                    graph.wire(pip.to).name.clone(),
                )
            })
            .collect();
        assert_eq!(
            switched,
            [
                ("LOGIC_OUTS12".to_owned(), "NL1BEG2".to_owned()),
                ("NL1BEG2".to_owned(), "BYP_ALT0".to_owned()),
            ]
        );
        for held in [
            "TBL_A",
            "LOGIC_OUTS12",
            "NL1BEG2",
            "BYP_ALT0",
            "BYP_L0",
            "AX",
        ] {
            assert!(
                ties.zero.contains(&at(held)),
                "`{held}` is not held at zero"
            );
        }
        assert!(!ties.zero.contains(&at("GFAN0")));

        // The free way routed over too: the other table's is over a cell's
        // input, and is not taken.
        let used = HashSet::from([at("GFAN0"), at("NL1BEG2")]);
        let grounds = table_grounds(&graph, &used, &empty);
        let mut ties = Ties::default();
        let err =
            tie_zero_from_table(&arch, &graph, &used, &grounds, &mut ties, at("AX")).unwrap_err();
        assert!(err.contains("no empty slice's lookup table"), "{err}");
        assert!(ties.pips.is_empty() && ties.zero.is_empty());

        // No empty table: nothing to take.
        let used = HashSet::from([at("GFAN0")]);
        let grounds = table_grounds(&graph, &used, &HashSet::new());
        let mut ties = Ties::default();
        assert!(tie_zero_from_table(&arch, &graph, &used, &grounds, &mut ties, at("AX")).is_err());
    }
}
