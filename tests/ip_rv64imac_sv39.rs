//! `ip/cpu/rv64imac`'s supervisor mode and Sv39 under directed programs
//! written for this repository (`tests/rv64imac_bench/sv39/*.S`), which
//! check themselves and halt with the number of the first check that
//! failed, or 0.
//!
//! | Program | What it checks |
//! |---------|----------------|
//! | `deleg.S` | `misa`; which bits of `medeleg` and `mideleg` exist; `sstatus` as a view of `mstatus`; MPP's WARL; the mode each trap lands in with and without delegation, a delegated exception from M staying in M; `sepc` / `stval` / SPP; SRET into U; U's illegal SRET, `sstatus`, WFI, SFENCE.VMA and counters; TSR, TW and TVM; `mcounteren` / `scounteren` for `cycle`, `time` and `instret` |
//! | `irq.S` | `sie` / `sip` as views through `mideleg`; a delegated interrupt not taken in M; SIE in S; SSIP and STIP from software, SEIP from the `irq_s_external` line; a machine interrupt in S going to M with MIE clear; M-level before S-level; vectored `stvec`; WFI in S waking with SIE clear; a vectored `stvec` and `mtvec` whose every vector carries out of the base's low four bits |
//! | `sv39.S` | a three-level walk to a 4 KiB page; a 2 MiB and a 1 GiB superpage, data and code through them; misaligned superpages; an invalid PTE, a read-only page, A clear, D clear (load, store, AMO, LR), W without R, a level-0 pointer, a reserved bit: each the right cause with the virtual address in `xtval`; SFENCE.VMA after setting D and after moving a page; SUM for loads and stores, and S never executing a U page; MXR; fetch faults with `xepc` and `xtval`, including an instruction straddling into an unmapped page; non-canonical addresses on all three kinds of access; page faults delegated to S; U running code through a U mapping and faulting when it returns to an S page; MPRV with MPP = S and U; back to Bare |
//!
//! Each also loads a word, a half-word and a byte at known offsets
//! (checks 90 to 92), so that the bench sees reads narrower than eight
//! lanes: `dmem_be` must carry a read's own lanes, and a run without
//! one narrow read fails.
//!
//! `programs_pass` runs each on the full build with no wait states and
//! with up to three on both ports (the bench checks the bus contract each
//! cycle), and on builds with one-entry TLBs and no branch prediction.
//!
//! `planted_faults_are_caught` plants one-line faults in the RTL and
//! requires some program to notice each, after requiring that the
//! unmodified core passes the same procedure.
//!
//! `a_predicted_jump_into_another_page_is_translated` runs a small program
//! written into this file (`JUMP_PAGE`): in S mode, a JAL that D predicts
//! jumps from one 4 KiB page into another mapped to an unrelated physical
//! page. It requires the unmodified core to fetch the target through the
//! target's own translation, and the core with the fetch's registered
//! translation kept across that jump to fetch the wrong page — which
//! neither the programs above nor the model's corpus notice.
//!
//! What this would catch: a misreading of the privileged manual on any
//! of the points above **that the programs' author did not share**, and
//! any pipeline or walker defect that changes the outcome of a check. What
//! it would not: a misreading made the same way in the RTL and in the
//! program — one person wrote both, from the same manual, so these are a
//! statement of what was intended and a check that the RTL does it, not
//! an independent reference. Nor anything no check looks at: the timing
//! of a walk, a TLB entry filled and never used, two TLB entries for one
//! page (the fill invalidates overlapping entries; nothing here makes two
//! fills of one page happen), interrupts at arbitrary cycles.

#![cfg(all(feature = "verilog", feature = "sim"))]

#[path = "rv64imac_bench/mod.rs"]
mod bench;
#[path = "jobs/mod.rs"]
mod jobs;

use std::fs;

use bench::{Bench, Tools};

const PROGRAMS: [&str; 3] = ["deleg", "irq", "sv39"];

/// Doublewords of RAM: 256 KiB, more than any program here.
const RAM_DWORDS: usize = 1 << 15;
/// No program comes near this.
const LIMIT: u64 = 200_000;

/// The programs as flat images, assembled and linked.
fn images(tools: &Tools) -> Vec<(String, Vec<u8>)> {
    let dir = bench::root().join("tests/rv64imac_bench/sv39");
    let scratch = bench::scratch("sv39");
    let out = PROGRAMS
        .iter()
        .map(|name| {
            let image = bench::build(
                tools,
                "rv64imac",
                &dir.join(format!("{name}.S")),
                &[],
                std::slice::from_ref(&dir),
                &dir.join("link.ld"),
                &scratch.join(format!("{name}.elf")),
            )
            .unwrap_or_else(|e| panic!("{name}.S: {e}"));
            ((*name).to_owned(), image.bytes)
        })
        .collect();
    let _ = fs::remove_dir_all(&scratch);
    out
}

/// Runs one image: `Ok` with the halt value, or why it did not halt.
fn run(design: &reticle::ir::Design, image: &[u8], stalls: u64) -> Result<u64, String> {
    run_cfg(design, image, stalls, true)
}

/// As [`run`], but `expect_narrow` says whether the memory port should see a
/// read of fewer than eight lanes. With a D-cache in front of RAM it will
/// not: a narrow load hits the cache or fills a whole line (all eight lanes),
/// so the narrowness is on the hart side, which this bench does not see.
fn run_cfg(
    design: &reticle::ir::Design,
    image: &[u8],
    stalls: u64,
    expect_narrow: bool,
) -> Result<u64, String> {
    let mut bench = Bench::new(design, RAM_DWORDS, stalls, 0x5EED);
    bench.check_contract = true;
    bench.load_bytes(image);
    bench.run_quiet(LIMIT)?;
    // Every program loads words and doublewords: without a cache, a core
    // asking for all eight lanes on every read is a failure here.
    if expect_narrow && bench.narrow_reads == 0 {
        return Err("no read asked for fewer than eight byte lanes".to_owned());
    }
    bench.halted.ok_or_else(|| "no halt value".to_owned())
}

#[test]
fn programs_pass() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let images = images(&tools);
    let builds: Vec<(&str, Vec<(&str, String)>)> = vec![
        ("full", vec![]),
        (
            "one-entry TLBs, no prediction, iterative multiplier",
            vec![
                ("TLB_BITS", "0".to_owned()),
                ("BRANCH_PRED", "0".to_owned()),
                ("MUL_FAST", "0".to_owned()),
            ],
        ),
        // The write-through caches on. These programs drive the page-table
        // walker (its PTE reads go through the D-cache), SFENCE.VMA / satp
        // writes (which invalidate it), narrow byte-lane loads, and device
        // writes to the halt register — so a cached build passing every check
        // exercises the D-cache's integration end to end. The device window
        // is at `0xF000_0000`, where this bench puts its registers, so those
        // accesses bypass the cache.
        (
            "I- and D-caches on",
            vec![
                ("ICACHE", "1".to_owned()),
                ("DCACHE", "1".to_owned()),
                ("DEV_BASE", format!("64'h{:016x}", bench::DEV_HALT)),
            ],
        ),
    ];
    for (what, params) in &builds {
        let design = bench::design(&sources, params);
        // With a D-cache, a narrow load to RAM is served from the cache or a
        // whole-line fill, so the memory port never sees a narrow read.
        let expect_narrow = !params.iter().any(|(k, v)| *k == "DCACHE" && v == "1");
        let runs: Vec<(String, u64)> = images
            .iter()
            .flat_map(|(name, _)| [0, 3].map(|s| (name.clone(), s)))
            .collect();
        let results = jobs::map(&runs, |(name, stalls)| {
            let image = &images.iter().find(|(n, _)| n == name).expect("built").1;
            run_cfg(&design, image, *stalls, expect_narrow)
        });
        for ((name, stalls), result) in runs.iter().zip(results) {
            match result {
                Ok(0) => {
                    println!("{name}.S on {what}, up to {stalls} wait states: every check holds")
                }
                Ok(n) => panic!("{name}.S on {what}, up to {stalls} wait states: check {n} fails"),
                Err(why) => panic!("{name}.S on {what}, up to {stalls} wait states: {why}"),
            }
        }
    }
    println!("toolchain: {}", tools.version);
}

/// A fault to plant: a name, the file, the text to find, its replacement.
struct Fault {
    name: &'static str,
    file: &'static str,
    find: &'static str,
    replace: &'static str,
}

const FAULTS: &[Fault] = &[
    // irq.S's checks 27 and 28 take an interrupt's vector past a carry out
    // of the base's low four bits (2026-12-12). Planted first in a split of
    // the adder that was measured and reverted, now in the adder itself.
    Fault {
        name: "stvec's interrupt vector drops the carry out of the base's low bits",
        file: "rv64imac.v",
        find: "wire [61:0] trap_base_s = stvec_base + ((stvec_vec & m_irq) ? {58'd0, irq_code} : 62'd0);",
        replace: "wire [61:0] trap_base_s = {stvec_base[61:4], stvec_base[3:0] + ((stvec_vec & m_irq) ? irq_code : 4'd0)};",
    },
    Fault {
        name: "mtvec's interrupt vector drops the carry out of the base's low bits",
        file: "rv64imac.v",
        find: "wire [61:0] trap_base_m = mtvec_base + ((mtvec_vec & m_irq) ? {58'd0, irq_code} : 62'd0);",
        replace: "wire [61:0] trap_base_m = {mtvec_base[61:4], mtvec_base[3:0] + ((mtvec_vec & m_irq) ? irq_code : 4'd0)};",
    },
    // The data TLB is looked up on rs1 and the immediate, not their sum
    // (2026-12-12): the carries the sum would have are each planted wrong,
    // and sv39.S's checks 74 to 76 reach a page through such a carry.
    Fault {
        name: "the data TLB drops the carry out of the page offset",
        file: "rv64imac.v",
        find: ".vc        (x_lo12[12]),",
        replace: ".vc        (1'b0),",
    },
    Fault {
        name: "the data TLB takes a negative offset as positive",
        file: "rv64imac.v",
        find: ".vneg      (x_imm[31]),",
        replace: ".vneg      (1'b0),",
    },
    Fault {
        name: "the data TLB carries into a megapage's index as if into its offset",
        file: "rv64imac_tlb.v",
        find: "wire        s_f9  = ~(|s_k[17:10]) & (s_x[9] == s_c9);",
        replace: "wire        s_f9  = ~(|s_k[17:10]) & (s_x[9] == s_g[8]);",
    },
    Fault {
        name: "medeleg is ignored",
        file: "rv64imac.v",
        find: "(m_irq ? irq_s : exc_deleg)",
        replace: "(m_irq ? irq_s : 1'b0)",
    },
    Fault {
        name: "SRET leaves SIE alone",
        file: "rv64imac.v",
        find: "mstatus_sie  <= mstatus_spie;",
        replace: "mstatus_sie  <= mstatus_sie;",
    },
    // Whether M traps is decided in X since 2026-12-14 (`x_bad`, into
    // `m_xbad`); M's `m_ill` makes only the cause. These are planted on the
    // decision.
    Fault {
        name: "TSR is ignored",
        file: "rv64imac.v",
        find: "(x_sret & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tsr)))",
        replace: "(x_sret & (priv == PRV_U))",
    },
    Fault {
        name: "MRET below M is legal",
        file: "rv64imac.v",
        find: "| (x_mret & (priv != PRV_M))",
        replace: "| (x_mret & 1'b0)",
    },
    Fault {
        name: "TVM is ignored by SFENCE.VMA",
        file: "rv64imac.v",
        find: "((x_sfence | x_svfence) & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tvm)))",
        replace: "((x_sfence | x_svfence) & (priv == PRV_U))",
    },
    // The software-pending bits and Sstc's STIP, against the masks, a
    // clock ahead (`irq_ss_r`, 2026-12-14).
    Fault {
        name: "a software-pending interrupt is never taken",
        file: "rv64imac.v",
        find: "irq_ss_r   <= irq_soft_d | (sstc_on & stip_d & irq_mask_a_d[5]);",
        replace: "irq_ss_r   <= sstc_on & stip_d & irq_mask_a_d[5];",
    },
    Fault {
        name: "U reads counters scounteren forbids",
        file: "rv64imac.v",
        find: "(cnt_m & ((priv == PRV_S) | cnt_s))",
        replace: "cnt_m",
    },
    // Not planted: a fetch walk begun beside D's redirect left not stale
    // (`wk_stale <= 1'b0` where it starts, which since 2026-12-12 reads
    // the fetch's copy of whether D moves, `d_redirect_f`). It matters only
    // to a walk that faults after D predicted away from it, which no
    // program arranges; the fault was tried here and in the main corpus
    // and went unnoticed in both.
    // A CSR access's legality is decided in X and registered into M
    // (`m_csr_bad`, 2026-12-12): kept once set, an illegal access leaves
    // every later one illegal. Since 2026-12-14 it reaches the decision
    // that M traps through `m_xbad`, with every other exception known in
    // X, and `m_csr_bad` makes only the cause (kept there, the fault went
    // unnoticed: no later access traps for it), so it is planted on that.
    Fault {
        name: "a CSR access's illegality is kept for the accesses after it",
        file: "rv64imac.v",
        find: "m_xbad      <= x_bad;",
        replace: "m_xbad      <= m_xbad | x_bad;",
    },
    Fault {
        name: "a delegated interrupt ignores SIE and the mode",
        file: "rv64imac.v",
        find: "mie_w[11:0] & mideleg_w[11:0] & {12{s_irq_en}}",
        replace: "mie_w[11:0] & mideleg_w[11:0]",
    },
    Fault {
        name: "S-level interrupts before M-level",
        file: "rv64imac.v",
        find: "wire        irq_s    = (irq_to_m == 12'd0);",
        replace: "wire        irq_s    = (irq_to_s != 12'd0);",
    },
    Fault {
        name: "the supervisor external line is not SEIP",
        file: "rv64imac.v",
        find: "wire        seip     = mip_se | irq_s_external;",
        replace: "wire        seip     = mip_se;",
    },
    Fault {
        name: "SUM is ignored",
        file: "rv64imac.v",
        find: "(~p[3] | (sum & (acc != ACC_X)))",
        replace: "(~p[3] | (acc != ACC_X))",
    },
    Fault {
        name: "S executes U pages under SUM",
        file: "rv64imac.v",
        find: "(~p[3] | (sum & (acc != ACC_X)))",
        replace: "(~p[3] | sum)",
    },
    Fault {
        name: "MXR is ignored",
        file: "rv64imac.v",
        find: "(p[0] | (mxr & p[2]))",
        replace: "p[0]",
    },
    Fault {
        name: "A is not checked",
        file: "rv64imac.v",
        find: "pte_ok = p[4]",
        replace: "pte_ok = 1'b1",
    },
    Fault {
        name: "D is not checked for a store",
        file: "rv64imac.v",
        find: "(p[1] & p[5])",
        replace: "p[1]",
    },
    Fault {
        name: "a misaligned superpage is accepted",
        file: "rv64imac.v",
        find: "(wk_lvl == 2'd2) ? (pte[27:10] != 18'd0)\n                         : (wk_lvl == 2'd1) ? (pte[18:10] != 9'd0)",
        replace: "(wk_lvl == 2'd2) ? 1'b0\n                         : (wk_lvl == 2'd1) ? 1'b0",
    },
    Fault {
        name: "SFENCE.VMA flushes nothing",
        file: "rv64imac.v",
        find: "assign tlb_flush     = m_done & (m_sfence | m_satp_remap) & ~dbg_defer;",
        replace: "assign tlb_flush     = 1'b0;",
    },
    Fault {
        name: "a straddling fetch fault names the first half",
        file: "rv64imac.v",
        find: "x_rest = {x_pc + {62'd0, x_ipf_hi}, 1'b0};",
        replace: "x_rest = {x_pc, 1'b0};",
    },
    Fault {
        name: "a non-canonical data address is translated",
        file: "rv64imac.v",
        find: "wire        x_canon = (&x_addr[63:38]) | ~(|x_addr[63:38]);",
        replace: "wire        x_canon = 1'b1;",
    },
    Fault {
        name: "MPRV is ignored",
        file: "rv64imac.v",
        find: "wire [1:0]  eff_prv   = mstatus_mprv ? mstatus_mpp : priv;",
        replace: "wire [1:0]  eff_prv   = priv;",
    },
    Fault {
        name: "satp takes any mode with bit 63 set",
        file: "rv64imac.v",
        find: "if (csr_wdata[63:60] == 4'h8) begin",
        replace: "if (csr_wdata[63]) begin",
    },
    Fault {
        name: "a reserved PTE bit is ignored",
        file: "rv64imac.v",
        find: " | (pte[60:54] != 7'd0)",
        replace: "",
    },
    Fault {
        name: "a load asks for every byte lane",
        file: "rv64imac.v",
        find: "assign cd_be    = wk_busy ? 8'hFF : m_be;",
        replace: "assign cd_be    = (~wk_busy & m_write) ? m_be : 8'hFF;",
    },
    Fault {
        name: "the walker reads level 1 with the level-0 index",
        file: "rv64imac.v",
        find: "(wk_lvl == 2'd2) ? wk_vpn[17:9] : wk_vpn[8:0];",
        replace: "wk_vpn[8:0];",
    },
    // Svinval.
    Fault {
        name: "SINVAL.VMA does not flush the TLBs",
        file: "rv64imac.v",
        find: "wire x_sfence = x_priv & ((x_ir[31:25] == 7'b0001001) | (x_ir[31:25] == 7'b0001011));",
        replace: "wire x_sfence = x_priv & (x_ir[31:25] == 7'b0001001);",
    },
    Fault {
        name: "a Svinval ordering fence is not a legal instruction",
        file: "rv64imac.v",
        find: "| (d_ir == 32'h1050_0073) | d_is_sfence | d_is_svfence;",
        replace: "| (d_ir == 32'h1050_0073) | d_is_sfence;",
    },
    Fault {
        name: "a Svinval ordering fence ignores U and TVM",
        file: "rv64imac.v",
        find: "| ((m_sfence | m_svfence) & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tvm)));",
        replace: "| ((m_sfence) & ((priv == PRV_U) | ((priv == PRV_S) & mstatus_tvm)));",
    },
    // The fetch's registered translation (`ft_same`).
    Fault {
        name: "a mispredicted transfer into another page keeps the fetch's translation",
        file: "rv64imac.v",
        find: "(m_do_br & (m_npc[62:11] == f_pc[62:11]))",
        replace: "m_do_br",
    },
    Fault {
        name: "the fetch's translation survives a page crossing",
        file: "rv64imac.v",
        find: "~(f_push & (f_pc[10:2] == 9'h1FF))",
        replace: "1'b1",
    },
    // Svnapot.
    Fault {
        name: "a NAPOT leaf is not recognized",
        file: "rv64imac.v",
        find: "pte[63] & pte_leaf & (wk_lvl == 2'd0) & (pte[13:10] == 4'b1000)",
        replace: "1'b0",
    },
    Fault {
        name: "a NAPOT TLB entry maps every sub-page to the first",
        file: "rv64imac_tlb.v",
        find: ": napot         ? {p[43:4], v[3:0]}",
        replace: ": napot         ? p",
    },
    Fault {
        name: "a wrong NAPOT encoding is accepted",
        file: "rv64imac.v",
        find: " & (pte[13:10] == 4'b1000)",
        replace: "",
    },
    // Svpbmt.
    Fault {
        name: "PBMT is honoured without menvcfg.PBMTE",
        file: "rv64imac.v",
        find: "(menvcfg_pbmte & pte_leaf & (pte[62:61] != 2'b11))",
        replace: "(pte_leaf & (pte[62:61] != 2'b11))",
    },
    Fault {
        name: "a reserved PBMT (11) is accepted",
        file: "rv64imac.v",
        find: "(pte[62:61] != 2'b11))",
        replace: "(1'b1))",
    },
    Fault {
        name: "Svpbmt accepts no nonzero PBMT (never honoured)",
        file: "rv64imac.v",
        find: "wire        pte_pbmt_ok = (pte[62:61] == 2'b00)\n                            | (menvcfg_pbmte & pte_leaf & (pte[62:61] != 2'b11));",
        replace: "wire        pte_pbmt_ok = (pte[62:61] == 2'b00);",
    },
];

/// The first program that does not pass on a core built from `sources`.
fn caught_by(sources: &[(String, String)], images: &[(String, Vec<u8>)]) -> Option<String> {
    let design = bench::design(sources, &[]);
    for (name, image) in images {
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&design, image, 2)));
        match outcome {
            Ok(Ok(0)) => {}
            Ok(Ok(n)) => return Some(format!("{name}.S check {n}")),
            Ok(Err(why)) => return Some(format!("{name}.S: {why}")),
            Err(payload) => {
                let why = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("a panic");
                return Some(format!(
                    "{name}.S: the bench stops it: {}",
                    why.lines().next().unwrap_or(why)
                ));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Svadu (SVADU=1): its own program and builds, because the feature is off
// in every build above.
// ---------------------------------------------------------------------------

/// svadu.S assembled and linked.
fn svadu_image(tools: &Tools) -> Vec<u8> {
    let dir = bench::root().join("tests/rv64imac_bench/sv39");
    let scratch = bench::scratch("svadu");
    let image = bench::build(
        tools,
        "rv64imac",
        &dir.join("svadu.S"),
        &[],
        std::slice::from_ref(&dir),
        &dir.join("link.ld"),
        &scratch.join("svadu.elf"),
    )
    .unwrap_or_else(|e| panic!("svadu.S: {e}"));
    let _ = fs::remove_dir_all(&scratch);
    image.bytes
}

/// The SVADU=1 builds svadu.S runs on: the full one, and one stripped down.
fn svadu_builds() -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    vec![
        ("full, SVADU=1", vec![("SVADU", "1".to_owned())]),
        (
            "one-entry TLBs, no prediction, iterative multiplier, SVADU=1",
            vec![
                ("SVADU", "1".to_owned()),
                ("TLB_BITS", "0".to_owned()),
                ("BRANCH_PRED", "0".to_owned()),
                ("MUL_FAST", "0".to_owned()),
            ],
        ),
    ]
}

#[test]
fn svadu_program_passes() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = svadu_image(&tools);
    for (what, params) in svadu_builds() {
        let design = bench::design(&sources, &params);
        for stalls in [0, 3] {
            match run(&design, &image, stalls) {
                Ok(0) => {
                    println!("svadu.S on {what}, up to {stalls} wait states: every check holds")
                }
                Ok(n) => panic!("svadu.S on {what}, up to {stalls} wait states: check {n} fails"),
                Err(why) => panic!("svadu.S on {what}, up to {stalls} wait states: {why}"),
            }
        }
    }
    println!("toolchain: {}", tools.version);
}

/// Faults that only a Svadu (SVADU=1) build can show.
const SVADU_FAULTS: &[Fault] = &[
    Fault {
        name: "Svadu never updates A/D",
        file: "rv64imac.v",
        find: "wire        wk_update    = adue & leaf_perm_ok & wk_ad_miss;",
        replace: "wire        wk_update    = 1'b0 & adue & leaf_perm_ok & wk_ad_miss;",
    },
    Fault {
        // The core's own behaviour until 2026-12-11, when Spike showed
        // that with ADUE set a fetch sets A rather than fault.
        name: "Svadu leaves a fetch's A to software (a fetch is Svade)",
        file: "rv64imac.v",
        find: "adue & leaf_perm_ok & wk_ad_miss",
        replace: "adue & ~wk_src_i & leaf_perm_ok & wk_ad_miss",
    },
    Fault {
        name: "Svadu does not set D on a store",
        file: "rv64imac.v",
        find: "pte | 64'h40 | (wk_store ? 64'h80 : 64'd0)",
        replace: "pte | 64'h40",
    },
    Fault {
        name: "menvcfg.ADUE is ignored (A/D updated regardless)",
        file: "rv64imac.v",
        find: "wire        adue         = (SVADU != 0) & menvcfg_adue;",
        replace: "wire        adue         = (SVADU != 0);",
    },
];

/// Whether svadu.S notices a core built from `sources` (SVADU=1).
fn svadu_caught_by(sources: &[(String, String)], image: &[u8]) -> Option<String> {
    let design = bench::design(sources, &[("SVADU", "1".to_owned())]);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&design, image, 2)));
    match outcome {
        Ok(Ok(0)) => None,
        Ok(Ok(n)) => Some(format!("svadu.S check {n}")),
        Ok(Err(why)) => Some(format!("svadu.S: {why}")),
        Err(payload) => {
            let why = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("a panic");
            Some(format!(
                "svadu.S: the bench stops it: {}",
                why.lines().next().unwrap_or(why)
            ))
        }
    }
}

#[test]
fn svadu_planted_faults_are_caught() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = svadu_image(&tools);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut items: Vec<Option<&Fault>> = vec![None];
    items.extend(SVADU_FAULTS.iter().map(Some));
    let results = jobs::map(&items, |fault| {
        let mut planted = sources.clone();
        if let Some(fault) = fault {
            let source = planted
                .iter_mut()
                .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
                .expect("the file");
            let count = source.1.matches(fault.find).count();
            if count != 1 {
                return Err(format!(
                    "{}: the text to replace occurs {count} times",
                    fault.name
                ));
            }
            source.1 = source.1.replace(fault.find, fault.replace);
        }
        Ok(svadu_caught_by(&planted, &image))
    });
    std::panic::set_hook(hook);
    let mut missed = Vec::new();
    for (fault, result) in items.iter().zip(results) {
        match (fault, result) {
            (None, Ok(None)) => println!("control: the unmodified SVADU=1 core passes"),
            (None, Ok(Some(by))) => missed.push(format!("the unmodified core fails: {by}")),
            (Some(f), Ok(Some(by))) => println!("{}: caught by {by}", f.name),
            (Some(f), Ok(None)) => missed.push(format!("{}: no program noticed", f.name)),
            (_, Err(why)) => missed.push(why),
        }
    }
    assert!(
        missed.is_empty(),
        "svadu faults not caught:\n{}",
        missed.join("\n")
    );
}

// ---------------------------------------------------------------------------
// ASIDs: a TLB behaviour the model has none of, so it is checked here. The
// program relies on stale TLB entries surviving, so it runs on the full
// (four-entry) build only.
// ---------------------------------------------------------------------------

fn asid_image(tools: &Tools) -> Vec<u8> {
    let dir = bench::root().join("tests/rv64imac_bench/sv39");
    let scratch = bench::scratch("asid");
    let image = bench::build(
        tools,
        "rv64imac",
        &dir.join("asid.S"),
        &[],
        std::slice::from_ref(&dir),
        &dir.join("link.ld"),
        &scratch.join("asid.elf"),
    )
    .unwrap_or_else(|e| panic!("asid.S: {e}"));
    let _ = fs::remove_dir_all(&scratch);
    image.bytes
}

#[test]
fn asid_program_passes() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = asid_image(&tools);
    let design = bench::design(&sources, &[]);
    for stalls in [0, 3] {
        match run(&design, &image, stalls) {
            Ok(0) => println!("asid.S, up to {stalls} wait states: every check holds"),
            Ok(n) => panic!("asid.S, up to {stalls} wait states: check {n} fails"),
            Err(why) => panic!("asid.S, up to {stalls} wait states: {why}"),
        }
    }
    println!("toolchain: {}", tools.version);
}

const ASID_FAULTS: &[Fault] = &[
    Fault {
        name: "satp.ASID reads zero",
        file: "rv64imac.v",
        find: "{satp_sv39, 3'd0, satp_asid, satp_ppn}",
        replace: "{satp_sv39, 3'd0, 16'd0, satp_ppn}",
    },
    Fault {
        name: "an ASID-specific flush flushes everything",
        file: "rv64imac_tlb.v",
        find: "if (flush_all | e_global | (e_asid == fasid)) v <= 1'b0;",
        replace: "if (1'b1) v <= 1'b0;",
    },
    Fault {
        name: "an ASID-specific flush flushes nothing of the named ASID",
        file: "rv64imac_tlb.v",
        find: "if (flush_all | e_global | (e_asid == fasid)) v <= 1'b0;",
        replace: "if (flush_all | e_global | (e_asid == {ASIDW{1'b1}})) v <= 1'b0;",
    },
    Fault {
        name: "a satp ASID-only change triggers a full flush",
        file: "rv64imac.v",
        find: "| (satp_wdata[43:0] != satp_ppn));",
        replace: "| 1'b1);",
    },
];

fn asid_caught_by(sources: &[(String, String)], image: &[u8]) -> Option<String> {
    let design = bench::design(sources, &[]);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&design, image, 2)));
    match outcome {
        Ok(Ok(0)) => None,
        Ok(Ok(n)) => Some(format!("asid.S check {n}")),
        Ok(Err(why)) => Some(format!("asid.S: {why}")),
        Err(payload) => {
            let why = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("a panic");
            Some(format!(
                "asid.S: the bench stops it: {}",
                why.lines().next().unwrap_or(why)
            ))
        }
    }
}

#[test]
fn asid_planted_faults_are_caught() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = asid_image(&tools);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut items: Vec<Option<&Fault>> = vec![None];
    items.extend(ASID_FAULTS.iter().map(Some));
    let results = jobs::map(&items, |fault| {
        let mut planted = sources.clone();
        if let Some(fault) = fault {
            let source = planted
                .iter_mut()
                .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
                .expect("the file");
            let count = source.1.matches(fault.find).count();
            if count != 1 {
                return Err(format!(
                    "{}: the text to replace occurs {count} times",
                    fault.name
                ));
            }
            source.1 = source.1.replace(fault.find, fault.replace);
        }
        Ok(asid_caught_by(&planted, &image))
    });
    std::panic::set_hook(hook);
    let mut missed = Vec::new();
    for (fault, result) in items.iter().zip(results) {
        match (fault, result) {
            (None, Ok(None)) => println!("control: the unmodified core passes"),
            (None, Ok(Some(by))) => missed.push(format!("the unmodified core fails: {by}")),
            (Some(f), Ok(Some(by))) => println!("{}: caught by {by}", f.name),
            (Some(f), Ok(None)) => missed.push(format!("{}: no program noticed", f.name)),
            (_, Err(why)) => missed.push(why),
        }
    }
    assert!(
        missed.is_empty(),
        "asid faults not caught:\n{}",
        missed.join("\n")
    );
}

// ---------------------------------------------------------------------------
// PMP (PMP_REGIONS=16): the four match modes, R/W/X and L, lowest-match
// wins, M bypass of an unlocked match, below-M deny, fetch-execute deny,
// walker PTE-read deny, and pmpaddr/pmpcfg locking. PMP is a pipeline
// pre-check (it blocks the request before the bus), so it is enforced with
// the caches on too.
// ---------------------------------------------------------------------------

fn pmp_image(tools: &Tools) -> Vec<u8> {
    let dir = bench::root().join("tests/rv64imac_bench/sv39");
    let scratch = bench::scratch("pmp");
    let image = bench::build(
        tools,
        "rv64imac",
        &dir.join("pmp.S"),
        &[],
        std::slice::from_ref(&dir),
        &dir.join("link.ld"),
        &scratch.join("pmp.elf"),
    )
    .unwrap_or_else(|e| panic!("pmp.S: {e}"));
    let _ = fs::remove_dir_all(&scratch);
    image.bytes
}

/// The PMP_REGIONS=16 builds pmp.S runs on. PMP is enforced with the caches
/// on too (it blocks the request before the bus).
fn pmp_builds() -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    vec![
        (
            "full, PMP_REGIONS=16",
            vec![("PMP_REGIONS", "16".to_owned())],
        ),
        (
            "one-entry TLBs, no prediction, iterative multiplier, PMP_REGIONS=16",
            vec![
                ("PMP_REGIONS", "16".to_owned()),
                ("TLB_BITS", "0".to_owned()),
                ("BRANCH_PRED", "0".to_owned()),
                ("MUL_FAST", "0".to_owned()),
            ],
        ),
        (
            "I- and D-caches on, PMP_REGIONS=16",
            vec![
                ("PMP_REGIONS", "16".to_owned()),
                ("ICACHE", "1".to_owned()),
                ("DCACHE", "1".to_owned()),
                ("DEV_BASE", format!("64'h{:016x}", bench::DEV_HALT)),
            ],
        ),
    ]
}

#[test]
fn pmp_program_passes() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = pmp_image(&tools);
    for (what, params) in pmp_builds() {
        let design = bench::design(&sources, &params);
        // A D-cache turns a narrow RAM read into a whole-line fill, so the
        // memory port never sees a narrow read.
        let narrow = !params.iter().any(|(k, v)| *k == "DCACHE" && v == "1");
        for stalls in [0, 3] {
            match run_cfg(&design, &image, stalls, narrow) {
                Ok(0) => println!("pmp.S on {what}, up to {stalls} wait states: every check holds"),
                Ok(n) => panic!("pmp.S on {what}, up to {stalls} wait states: check {n} fails"),
                Err(why) => panic!("pmp.S on {what}, up to {stalls} wait states: {why}"),
            }
        }
    }
    println!("toolchain: {}", tools.version);
}

const PMP_FAULTS: &[Fault] = &[
    Fault {
        name: "PMP never denies (always allows)",
        file: "rv64imac.v",
        find: "pmp_ok = allow;",
        replace: "pmp_ok = 1'b1;",
    },
    Fault {
        name: "M does not bypass an unlocked match",
        file: "rv64imac.v",
        find: "pmp_perm = ((prv == PRV_M) & ~cfg[7]) ? 1'b1 : rwx;",
        replace: "pmp_perm = ((prv == PRV_M) & ~cfg[7] & 1'b0) ? 1'b1 : rwx;",
    },
    Fault {
        name: "a locked region is bypassed in M (L ignored)",
        file: "rv64imac.v",
        find: "((prv == PRV_M) & ~cfg[7])",
        replace: "(prv == PRV_M)",
    },
    Fault {
        name: "the highest-numbered match wins, not the lowest",
        file: "rv64imac.v",
        find: "lowest[k] = hit[k] & ~(|(hit & below));",
        replace: "lowest[k] = hit[k] & ~(|(hit >> (k + 1)));",
    },
    Fault {
        name: "an unmatched access is denied in M",
        file: "rv64imac.v",
        find: "if (!found) allow = (prv == PRV_M);",
        replace: "if (!found) allow = 1'b0;",
    },
    // The PTE read's check, registered in the walker's states (until
    // 2026-12-11 a combinational `wk_pmp_bad = wk_busy & ~wk_pmp`).
    Fault {
        name: "a PTE read is not PMP-checked",
        file: "rv64imac.v",
        find: "wire        wk_pmp_bad = wk_busy & wk_pok & ~((PMP_REGIONS == 0) | wk_asked | wk_pr);",
        replace: "wire        wk_pmp_bad = 1'b0;",
    },
    // (Until 2026-12-12 the matcher answered in the clock it was given
    // the address: `wk_pv <= wk_busy & ~wk_rdy & ...`.)
    Fault {
        name: "the walker's registered check outlives a step to the next level",
        file: "rv64imac.v",
        find: "wk_pv   <= wk_ps & wk_busy & ~wk_rdy & ~pmp_we & ~pw_v;",
        replace: "wk_pv   <= wk_ps & wk_busy & ~pmp_we & ~pw_v;",
    },
    // The matcher's inputs registered (2026-12-12): each client's check is
    // valid only a clock after the matcher took that client's address.
    Fault {
        name: "the walker's check is taken before the matcher has `wk_a`",
        file: "rv64imac.v",
        find: "wk_pv   <= wk_ps & wk_busy & ~wk_rdy & ~pmp_we & ~pw_v;",
        replace: "wk_pv   <= wk_busy & ~wk_rdy & ~pmp_we & ~pw_v;",
    },
    Fault {
        name: "M's check is taken before the matcher has M's address",
        file: "rv64imac.v",
        find: "m_pmp_v <= m_ps;",
        replace: "m_pmp_v <= m_xok & ~wk_busy;",
    },
    Fault {
        name: "the doubleword check is taken before the matcher has the doubleword",
        file: "rv64imac.v",
        find: "fd_v    <= fd_hold & fd_ps;",
        replace: "fd_v    <= fd_hold & s_fetch;",
    },
    // The fetch's check, registered a clock ahead (until 2026-12-11 a
    // combinational `pmp_ok` in front of the request).
    Fault {
        name: "a fetch is not PMP-checked for execute",
        file: "rv64imac.v",
        find: "wire        f_pmp_fault = f_want & f_iok & f_pmp_k & ~f_pmp_x & ~dbg_exec;",
        replace: "wire        f_pmp_fault = 1'b0;",
    },
    Fault {
        name: "the fetch's page check never denies",
        file: "rv64imac.v",
        find: "pmp_page = {uni, ok};",
        replace: "pmp_page = {uni, 1'b1};",
    },
    Fault {
        name: "a NAPOT region smaller than a page is taken as covering it",
        file: "rv64imac.v",
        find: "whole[k] = touch[k] & (&ai[8:0]);",
        replace: "whole[k] = touch[k];",
    },
    Fault {
        name: "a page is always taken as uniform",
        file: "rv64imac.v",
        find: "uni  = ~(|touch) | (|(first & whole));",
        replace: "uni  = 1'b1;",
    },
    Fault {
        name: "the doubleword check outlives a push",
        file: "rv64imac.v",
        find: "& ~redirect & ~f_push;",
        replace: "& ~redirect;",
    },
    Fault {
        name: "the doubleword check outlives a redirect within the page",
        file: "rv64imac.v",
        find: "& ~redirect & ~f_push;",
        replace: "& ~f_push;",
    },
    Fault {
        name: "the page check is kept when the translation it used was stale",
        file: "rv64imac.v",
        find: "assign fp_nc      = ft_same_nx & (~f_tr | ft_same);",
        replace: "assign fp_nc      = ft_same_nx;",
    },
    Fault {
        name: "the page check is used a clock early, on the page taken before",
        file: "rv64imac.v",
        find: "fp_v    <= pg_v & fp_nc;",
        replace: "fp_v    <= fp_nc;",
    },
    Fault {
        name: "the doubleword check is taken from a clock the matcher served M or the walker",
        file: "rv64imac.v",
        find: "fd_ps   <= fd_hold & s_fetch;",
        replace: "fd_ps   <= fd_hold;",
    },
    // Not planted, because nothing here catches it: the fetch taking the
    // matcher while the walker has it (`s_fetch = ~m_psel`). A data walk
    // holds M, which keeps the fetch off the matcher anyway, and during a
    // fetch walk the fetch has no translation to ask with; only a walk a
    // redirect left stale, running while the fetch goes on in a page a
    // region boundary crosses, would show it, and no program arranges that.
    Fault {
        name: "the fetch takes the matcher while M has it",
        file: "rv64imac.v",
        find: "assign      s_fetch  = ~wk_busy & ~m_psel & ~x_pmem;",
        replace: "assign      s_fetch  = ~wk_busy & ~x_pmem;",
    },
    // The matcher takes an untranslated access's address in X (2026-12-12).
    Fault {
        name: "the fetch takes the matcher while X has it",
        file: "rv64imac.v",
        find: "assign      s_fetch  = ~wk_busy & ~m_psel & ~x_pmem;",
        replace: "assign      s_fetch  = ~wk_busy & ~m_psel;",
    },
    Fault {
        name: "the matcher takes a translated access's virtual address in X",
        file: "rv64imac.v",
        find: "& ~(satp_sv39 & (eff_prv != PRV_M) & ~dbg_exec);",
        replace: ";",
    },
    // Not planted, because it cannot be seen: X's address taken for M on an
    // edge M held the matcher (`x_psel` without `~m_psel`). M leaves with
    // its access unchecked only by trapping, and a trap flushes X, so the
    // access in X never reaches M on that edge.
    Fault {
        name: "a PMP CSR write does not refetch",
        file: "rv64imac.v",
        find: "| ((PMP_REGIONS != 0) & (x_csra[11:5] == 7'b0011101));",
        replace: ";",
    },
    // The PMP decisions kept beside the data TLB's entries (2026-12-12),
    // found by a scan after each fill (checks 24 to 32).
    Fault {
        name: "a kept PMP decision never denies",
        file: "rv64imac.v",
        find: "& ((m_pmp_v & ~m_pmp_r) | m_pkd);",
        replace: "& (m_pmp_v & ~m_pmp_r);",
    },
    Fault {
        name: "a store takes a kept decision's answer for a load",
        file: "rv64imac.v",
        find: "dt_pmv_x & ~((x_acc == ACC_W) ? dp_w : dp_r);",
        replace: "dt_pmv_x & ~dp_r;",
    },
    Fault {
        name: "an access in M uses a kept decision",
        file: "rv64imac.v",
        find: "wire [TLB_N-1:0] dt_pmv_x = dp_v & {TLB_N{x_tr & ~pw_v}};",
        replace: "wire [TLB_N-1:0] dt_pmv_x = dp_v & {TLB_N{~pw_v}};",
    },
    Fault {
        name: "a PMP CSR write leaves the kept decisions",
        file: "rv64imac.v",
        find: "& ~(dt_fill ? dt_wslot : {TLB_N{1'b0}}) & {TLB_N{~pw_v}};",
        replace: "& ~(dt_fill ? dt_wslot : {TLB_N{1'b0}});",
    },
    Fault {
        name: "an entry a fill writes keeps the decision of the page before",
        file: "rv64imac.v",
        find: "& ~(dt_fill ? dt_wslot : {TLB_N{1'b0}}) & {TLB_N{~pw_v}};",
        replace: "& {TLB_N{~pw_v}};",
    },
    Fault {
        name: "M takes the entry its walk filled as keeping a decision that allows",
        file: "rv64imac.v",
        find: "dt_pmv <= {TLB_N{1'b0}};",
        replace: ";",
    },
    Fault {
        name: "M takes the entry its walk filled as keeping a decision that denies",
        file: "rv64imac.v",
        find: "dt_pmd <= {TLB_N{1'b0}};",
        replace: ";",
    },
    Fault {
        name: "the scan takes a NAPOT region as covering a range it is inside",
        file: "rv64imac.v",
        find: "ps_whole = ps_touch & (&ps_mk[9:0]) & ((ps_mk[27:10] & ps_gm) == ps_gm);",
        replace: "ps_whole = ps_touch & (&ps_mk[9:0]);",
    },
    Fault {
        name: "the scan takes a NAPOT region smaller than a page as covering it",
        file: "rv64imac.v",
        find: "ps_whole = ps_touch & (&ps_mk[9:0]) & ((ps_mk[27:10] & ps_gm) == ps_gm);",
        replace: "ps_whole = ps_touch;",
    },
    Fault {
        name: "the scan takes a superpage as its first page",
        file: "rv64imac.v",
        find: "ps_gm   <= fill_gm;",
        replace: "ps_gm   <= 18'd0;",
    },
    Fault {
        name: "the scan takes a TOR region whose top is the range's start as covering it",
        file: "rv64imac.v",
        find: "ps_whole = (ps_lt | (ps_eq & ps_lz)) & ~ps_lt_n & ~ps_eq_n;",
        replace: "ps_whole = (ps_lt | (ps_eq & ps_lz)) & ~ps_lt_n;",
    },
    Fault {
        name: "the scan compares a region before it has been read",
        file: "rv64imac.v",
        find: "wire             ps_done = ps_busy & ps_fv & (ps_touch | ps_last);",
        replace: "wire             ps_done = ps_busy & (ps_touch | ps_last);",
    },
    Fault {
        name: "the scan takes a range no region touches as allowed",
        file: "rv64imac.v",
        find: "(ps_wr & {TLB_N{ps_touch & ps_cfg[0]}})",
        replace: "(ps_wr & {TLB_N{~ps_touch | ps_cfg[0]}})",
    },
    // Not planted, because nothing here can arrange it: a scan carried on
    // across a PMP CSR write (`ps_busy` kept on `pmp_we | pw_v`), which
    // would need a walk to fill the data TLB within seventeen clocks before
    // the write commits; and `~pw_v` in `dt_pmv_x`, which only matters to
    // an access in X on the edge a write lands, and the write's refetch
    // has emptied X by then.
];

/// The first of pmp.S's runs that notices the fault, with no wait states
/// and then with up to two: the registered fetch checks make some faults
/// a matter of one clock, which a wait state can hide.
fn pmp_caught_by(sources: &[(String, String)], image: &[u8]) -> Option<String> {
    let design = bench::design(sources, &[("PMP_REGIONS", "16".to_owned())]);
    [0, 2].into_iter().find_map(|stalls| {
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&design, image, stalls)));
        match outcome {
            Ok(Ok(0)) => None,
            Ok(Ok(n)) => Some(format!("pmp.S check {n}, up to {stalls} wait states")),
            Ok(Err(why)) => Some(format!("pmp.S, up to {stalls} wait states: {why}")),
            Err(payload) => {
                let why = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("a panic");
                Some(format!(
                    "pmp.S: the bench stops it: {}",
                    why.lines().next().unwrap_or(why)
                ))
            }
        }
    })
}

#[test]
fn pmp_planted_faults_are_caught() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = pmp_image(&tools);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut items: Vec<Option<&Fault>> = vec![None];
    items.extend(PMP_FAULTS.iter().map(Some));
    let results = jobs::map(&items, |fault| {
        let mut planted = sources.clone();
        if let Some(fault) = fault {
            let source = planted
                .iter_mut()
                .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
                .expect("the file");
            let count = source.1.matches(fault.find).count();
            if count != 1 {
                return Err(format!(
                    "{}: the text to replace occurs {count} times",
                    fault.name
                ));
            }
            source.1 = source.1.replace(fault.find, fault.replace);
        }
        Ok(pmp_caught_by(&planted, &image))
    });
    std::panic::set_hook(hook);
    let mut missed = Vec::new();
    for (fault, result) in items.iter().zip(results) {
        match (fault, result) {
            (None, Ok(None)) => println!("control: the unmodified PMP_REGIONS=16 core passes"),
            (None, Ok(Some(by))) => missed.push(format!("the unmodified core fails: {by}")),
            (Some(f), Ok(Some(by))) => println!("{}: caught by {by}", f.name),
            (Some(f), Ok(None)) => missed.push(format!("{}: no program noticed", f.name)),
            (_, Err(why)) => missed.push(why),
        }
    }
    assert!(
        missed.is_empty(),
        "pmp faults not caught:\n{}",
        missed.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Sstc (EXT_SSTC=1): stimecmp and menvcfg.STCE, hardware STIP from
// (time >= stimecmp), a software STIP write ignored, the S-mode gating, and
// a delegated supervisor timer interrupt. Sstc is in the CSR file and the
// mip logic, independent of the caches, so it runs on all three builds.
// ---------------------------------------------------------------------------

fn sstc_image(tools: &Tools) -> Vec<u8> {
    let dir = bench::root().join("tests/rv64imac_bench/sv39");
    let scratch = bench::scratch("sstc");
    let image = bench::build(
        tools,
        "rv64imac",
        &dir.join("sstc.S"),
        &[],
        std::slice::from_ref(&dir),
        &dir.join("link.ld"),
        &scratch.join("sstc.elf"),
    )
    .unwrap_or_else(|e| panic!("sstc.S: {e}"));
    let _ = fs::remove_dir_all(&scratch);
    image.bytes
}

fn sstc_builds() -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    vec![
        ("full, EXT_SSTC=1", vec![("EXT_SSTC", "1".to_owned())]),
        (
            "one-entry TLBs, no prediction, iterative multiplier, EXT_SSTC=1",
            vec![
                ("EXT_SSTC", "1".to_owned()),
                ("TLB_BITS", "0".to_owned()),
                ("BRANCH_PRED", "0".to_owned()),
                ("MUL_FAST", "0".to_owned()),
            ],
        ),
        (
            "I- and D-caches on, EXT_SSTC=1",
            vec![
                ("EXT_SSTC", "1".to_owned()),
                ("ICACHE", "1".to_owned()),
                ("DCACHE", "1".to_owned()),
                ("DEV_BASE", format!("64'h{:016x}", bench::DEV_HALT)),
            ],
        ),
    ]
}

#[test]
fn sstc_program_passes() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = sstc_image(&tools);
    for (what, params) in sstc_builds() {
        let design = bench::design(&sources, &params);
        let narrow = !params.iter().any(|(k, v)| *k == "DCACHE" && v == "1");
        for stalls in [0, 3] {
            match run_cfg(&design, &image, stalls, narrow) {
                Ok(0) => {
                    println!("sstc.S on {what}, up to {stalls} wait states: every check holds")
                }
                Ok(n) => panic!("sstc.S on {what}, up to {stalls} wait states: check {n} fails"),
                Err(why) => panic!("sstc.S on {what}, up to {stalls} wait states: {why}"),
            }
        }
    }
    println!("toolchain: {}", tools.version);
}

const SSTC_FAULTS: &[Fault] = &[
    Fault {
        name: "STIP is not hardware-driven",
        file: "rv64imac.v",
        find: "wire        stip     = sstc_on ? (mtime >= stimecmp_r) : mip_st;",
        replace: "wire        stip     = mip_st;",
    },
    Fault {
        name: "the time vs stimecmp comparison is inverted",
        file: "rv64imac.v",
        find: "sstc_on ? (mtime >= stimecmp_r)",
        replace: "sstc_on ? (mtime < stimecmp_r)",
    },
    Fault {
        name: "menvcfg.STCE is not writable",
        file: "rv64imac.v",
        find: "menvcfg_stce  <= (EXT_SSTC != 0) & csr_wdata[63];",
        replace: "menvcfg_stce  <= 1'b0;",
    },
    Fault {
        name: "stimecmp ignores writes",
        file: "rv64imac.v",
        find: "12'h14D: if (EXT_SSTC != 0) stimecmp_r <= csr_wdata;",
        replace: "12'h14D: if (EXT_SSTC != 0) stimecmp_r <= stimecmp_r;",
    },
    Fault {
        name: "the stimecmp S-mode gating is ignored",
        file: "rv64imac.v",
        find: "wire csr_stc_bad = x_csr_stc & (priv == PRV_S) & (~menvcfg_stce | ~mcen[1]);",
        replace: "wire csr_stc_bad = 1'b0;",
    },
    // Taken a clock ahead into `irq_ss_r` with the software bits since
    // 2026-12-14.
    Fault {
        name: "the Sstc timer is never taken",
        file: "rv64imac.v",
        find: "irq_ss_r   <= irq_soft_d | (sstc_on & stip_d & irq_mask_a_d[5]);",
        replace: "irq_ss_r   <= irq_soft_d;",
    },
];

fn sstc_caught_by(sources: &[(String, String)], image: &[u8]) -> Option<String> {
    let design = bench::design(sources, &[("EXT_SSTC", "1".to_owned())]);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&design, image, 2)));
    match outcome {
        Ok(Ok(0)) => None,
        Ok(Ok(n)) => Some(format!("sstc.S check {n}")),
        Ok(Err(why)) => Some(format!("sstc.S: {why}")),
        Err(payload) => {
            let why = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("a panic");
            Some(format!(
                "sstc.S: the bench stops it: {}",
                why.lines().next().unwrap_or(why)
            ))
        }
    }
}

#[test]
fn sstc_planted_faults_are_caught() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = sstc_image(&tools);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut items: Vec<Option<&Fault>> = vec![None];
    items.extend(SSTC_FAULTS.iter().map(Some));
    let results = jobs::map(&items, |fault| {
        let mut planted = sources.clone();
        if let Some(fault) = fault {
            let source = planted
                .iter_mut()
                .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
                .expect("the file");
            let count = source.1.matches(fault.find).count();
            if count != 1 {
                return Err(format!(
                    "{}: the text to replace occurs {count} times",
                    fault.name
                ));
            }
            source.1 = source.1.replace(fault.find, fault.replace);
        }
        Ok(sstc_caught_by(&planted, &image))
    });
    std::panic::set_hook(hook);
    let mut missed = Vec::new();
    for (fault, result) in items.iter().zip(results) {
        match (fault, result) {
            (None, Ok(None)) => println!("control: the unmodified EXT_SSTC=1 core passes"),
            (None, Ok(Some(by))) => missed.push(format!("the unmodified core fails: {by}")),
            (Some(f), Ok(Some(by))) => println!("{}: caught by {by}", f.name),
            (Some(f), Ok(None)) => missed.push(format!("{}: no program noticed", f.name)),
            (_, Err(why)) => missed.push(why),
        }
    }
    assert!(
        missed.is_empty(),
        "sstc faults not caught:\n{}",
        missed.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Access faults: a bus error on a fetch, a load/store/AMO, LR/SC and the
// walker's PTE reads. The program arms the bench's FAULT register and expects
// causes 1/5/7; it runs on the uncached builds only, because the optional
// caches have no bus-error path (a cached build ties the error inputs off).
// ---------------------------------------------------------------------------

fn accessfault_image(tools: &Tools) -> Vec<u8> {
    let dir = bench::root().join("tests/rv64imac_bench/sv39");
    let scratch = bench::scratch("accessfault");
    let image = bench::build(
        tools,
        "rv64imac",
        &dir.join("accessfault.S"),
        &[],
        std::slice::from_ref(&dir),
        &dir.join("link.ld"),
        &scratch.join("accessfault.elf"),
    )
    .unwrap_or_else(|e| panic!("accessfault.S: {e}"));
    let _ = fs::remove_dir_all(&scratch);
    image.bytes
}

/// The uncached builds accessfault.S runs on.
fn accessfault_builds() -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    vec![
        ("full", vec![]),
        (
            "one-entry TLBs, no prediction, iterative multiplier",
            vec![
                ("TLB_BITS", "0".to_owned()),
                ("BRANCH_PRED", "0".to_owned()),
                ("MUL_FAST", "0".to_owned()),
            ],
        ),
    ]
}

#[test]
fn accessfault_program_passes() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = accessfault_image(&tools);
    for (what, params) in accessfault_builds() {
        let design = bench::design(&sources, &params);
        for stalls in [0, 3] {
            match run(&design, &image, stalls) {
                Ok(0) => {
                    println!(
                        "accessfault.S on {what}, up to {stalls} wait states: every check holds"
                    )
                }
                Ok(n) => {
                    panic!("accessfault.S on {what}, up to {stalls} wait states: check {n} fails")
                }
                Err(why) => panic!("accessfault.S on {what}, up to {stalls} wait states: {why}"),
            }
        }
    }
    println!("toolchain: {}", tools.version);
}

const ACCESSFAULT_FAULTS: &[Fault] = &[
    Fault {
        name: "a data access fault is never raised",
        file: "rv64imac.v",
        find: "if (m_acc_err | wk_dafault) m_af <= 1'b1;",
        replace: "if (1'b0) m_af <= 1'b1;",
    },
    Fault {
        name: "a fetch bus error is ignored (treated as good data)",
        file: "rv64imac.v",
        find: "wire        f_faf   = wk_afq | (f_err & ~bus_stale) | f_pmp_fault;",
        replace: "wire        f_faf   = wk_afq | f_pmp_fault;",
    },
    Fault {
        name: "a load access fault is reported as a store (wrong cause)",
        file: "rv64imac.v",
        find: "exc_code = m_is_st ? 4'd7 : 4'd5;",
        replace: "exc_code = 4'd7;",
    },
    Fault {
        name: "an instruction access fault uses the page-fault cause",
        file: "rv64imac.v",
        find: "x_ipf     ? (x_iaf ? 4'd1 : 4'd12)",
        replace: "x_ipf     ? 4'd12",
    },
    Fault {
        name: "a bus-errored PTE read is not an access fault",
        file: "rv64imac.v",
        find: "wire        wk_rerr     = wk_busy & ~wk_wb & wk_rdy & cd_err;",
        replace: "wire        wk_rerr     = 1'b0;",
    },
    // A fetch walk's fault is pushed a clock after the walk ends in it
    // (2026-12-12): its access-fault bit, registered (`wk_afq`).
    Fault {
        name: "a fetch walk's access fault is pushed as a page fault",
        file: "rv64imac.v",
        find: "wk_afq  <= wk_iafault_nr & ~redirect;",
        replace: "wk_afq  <= 1'b0;",
    },
    Fault {
        name: "a bus-errored data access still completes",
        file: "rv64imac.v",
        find: "(m_req_nt & cd_ready & ~cd_err & (~m_rmw | amo_ph))",
        replace: "(m_req_nt & cd_ready & (~m_rmw | amo_ph))",
    },
];

fn accessfault_caught_by(sources: &[(String, String)], image: &[u8]) -> Option<String> {
    let design = bench::design(sources, &[]);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&design, image, 2)));
    match outcome {
        Ok(Ok(0)) => None,
        Ok(Ok(n)) => Some(format!("accessfault.S check {n}")),
        Ok(Err(why)) => Some(format!("accessfault.S: {why}")),
        Err(payload) => {
            let why = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("a panic");
            Some(format!(
                "accessfault.S: the bench stops it: {}",
                why.lines().next().unwrap_or(why)
            ))
        }
    }
}

#[test]
fn accessfault_planted_faults_are_caught() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = accessfault_image(&tools);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut items: Vec<Option<&Fault>> = vec![None];
    items.extend(ACCESSFAULT_FAULTS.iter().map(Some));
    let results = jobs::map(&items, |fault| {
        let mut planted = sources.clone();
        if let Some(fault) = fault {
            let source = planted
                .iter_mut()
                .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
                .expect("the file");
            let count = source.1.matches(fault.find).count();
            if count != 1 {
                return Err(format!(
                    "{}: the text to replace occurs {count} times",
                    fault.name
                ));
            }
            source.1 = source.1.replace(fault.find, fault.replace);
        }
        Ok(accessfault_caught_by(&planted, &image))
    });
    std::panic::set_hook(hook);
    let mut missed = Vec::new();
    for (fault, result) in items.iter().zip(results) {
        match (fault, result) {
            (None, Ok(None)) => println!("control: the unmodified core passes"),
            (None, Ok(Some(by))) => missed.push(format!("the unmodified core fails: {by}")),
            (Some(f), Ok(Some(by))) => println!("{}: caught by {by}", f.name),
            (Some(f), Ok(None)) => missed.push(format!("{}: no program noticed", f.name)),
            (_, Err(why)) => missed.push(why),
        }
    }
    assert!(
        missed.is_empty(),
        "accessfault faults not caught:\n{}",
        missed.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Triggers (Sdtrig), built with TRIGGERS = 2.
// ---------------------------------------------------------------------------

fn trig_image(tools: &Tools) -> Vec<u8> {
    let dir = bench::root().join("tests/rv64imac_bench/sv39");
    let scratch = bench::scratch("trig");
    let image = bench::build(
        tools,
        "rv64imac",
        &dir.join("trig.S"),
        &[],
        std::slice::from_ref(&dir),
        &dir.join("link.ld"),
        &scratch.join("trig.elf"),
    )
    .unwrap_or_else(|e| panic!("trig.S: {e}"));
    let _ = fs::remove_dir_all(&scratch);
    image.bytes
}

/// The TRIGGERS=2 builds trig.S runs on. A trigger fires before the access,
/// so it works with the caches on as well.
fn trig_builds() -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    vec![
        ("full, TRIGGERS=2", vec![("TRIGGERS", "2".to_owned())]),
        (
            "one-entry TLBs, no prediction, iterative multiplier, TRIGGERS=2",
            vec![
                ("TRIGGERS", "2".to_owned()),
                ("TLB_BITS", "0".to_owned()),
                ("BRANCH_PRED", "0".to_owned()),
                ("MUL_FAST", "0".to_owned()),
            ],
        ),
        (
            "I- and D-caches on, TRIGGERS=2",
            vec![
                ("TRIGGERS", "2".to_owned()),
                ("ICACHE", "1".to_owned()),
                ("DCACHE", "1".to_owned()),
                ("DEV_BASE", format!("64'h{:016x}", bench::DEV_HALT)),
            ],
        ),
    ]
}

#[test]
fn trigger_program_passes() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = trig_image(&tools);
    for (what, params) in trig_builds() {
        let design = bench::design(&sources, &params);
        let narrow = !params.iter().any(|(k, v)| *k == "DCACHE" && v == "1");
        for stalls in [0, 3] {
            match run_cfg(&design, &image, stalls, narrow) {
                Ok(0) => {
                    println!("trig.S on {what}, up to {stalls} wait states: every check holds");
                }
                Ok(n) => panic!("trig.S on {what}, up to {stalls} wait states: check {n} fails"),
                Err(why) => panic!("trig.S on {what}, up to {stalls} wait states: {why}"),
            }
        }
    }
    println!("toolchain: {}", tools.version);
}

const TRIG_FAULTS: &[Fault] = &[
    Fault {
        name: "an execute trigger never fires",
        file: "rv64imac.v",
        find: "hit_e  = t1[2] & (t1[10:7] == 4'd0) & ~t1[19] & pmE",
        replace: "hit_e  = 1'b0 & t1[2] & (t1[10:7] == 4'd0) & ~t1[19] & pmE",
    },
    Fault {
        name: "a load-address trigger never fires",
        file: "rv64imac.v",
        find: "hit_la = t1[0] & trg_is_load  & (t1[10:7] == 4'd0) & ~t1[19] & pmD",
        replace: "hit_la = 1'b0 & t1[0] & trg_is_load  & (t1[10:7] == 4'd0) & ~t1[19] & pmD",
    },
    Fault {
        name: "a store-address trigger never fires",
        file: "rv64imac.v",
        find: "hit_sa = t1[1] & trg_is_store & (t1[10:7] == 4'd0) & ~t1[19] & pmD",
        replace: "hit_sa = 1'b0 & t1[1] & trg_is_store & (t1[10:7] == 4'd0) & ~t1[19] & pmD",
    },
    Fault {
        name: "a store-data trigger never fires",
        file: "rv64imac.v",
        find: "hit_sd = t1[1] & trg_is_store & (t1[10:7] == 4'd0) & t1[19] & pmD",
        replace: "hit_sd = 1'b0 & t1[1] & trg_is_store & (t1[10:7] == 4'd0) & t1[19] & pmD",
    },
    Fault {
        name: "a trigger fires regardless of address (match ignored)",
        file: "rv64imac.v",
        find: "& (tdata2_r[mi] == {x_pc, 1'b0});",
        replace: "& 1'b1;",
    },
    // The address match is made on rs1 and the immediate (`sum_eq`), not
    // on their sum; trig.S's checks 18 to 20 reach the address through
    // offsets whose sum carries.
    Fault {
        name: "the address match ignores the carries of rs1 + imm",
        file: "rv64imac.v",
        find: "sum_eq = ((a ^ b ^ c) == {co[62:0], 1'b0});",
        replace: "sum_eq = ((a ^ b ^ c) == 64'd0);",
    },
    Fault {
        name: "the address match takes each carry from the bit above",
        file: "rv64imac.v",
        find: "sum_eq = ((a ^ b ^ c) == {co[62:0], 1'b0});",
        replace: "sum_eq = ((a ^ b ^ c) == {1'b0, co[63:1]});",
    },
    Fault {
        name: "action 1 (enter debug) is allowed without dmode",
        file: "rv64imac.v",
        find: "wire [3:0] act_in = (dmode_in & (csr_wdata[15:12] == 4'd1)) ? 4'd1 : 4'd0;",
        replace: "wire [3:0] act_in = (csr_wdata[15:12] == 4'd1) ? 4'd1 : 4'd0;",
    },
];

fn trig_caught_by(sources: &[(String, String)], image: &[u8]) -> Option<String> {
    let design = bench::design(sources, &[("TRIGGERS", "2".to_owned())]);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&design, image, 2)));
    match outcome {
        Ok(Ok(0)) => None,
        Ok(Ok(n)) => Some(format!("trig.S check {n}")),
        Ok(Err(why)) => Some(format!("trig.S: {why}")),
        Err(payload) => {
            let why = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("a panic");
            Some(format!(
                "trig.S: the bench stops it: {}",
                why.lines().next().unwrap_or(why)
            ))
        }
    }
}

#[test]
fn trigger_planted_faults_are_caught() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = trig_image(&tools);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut items: Vec<Option<&Fault>> = vec![None];
    items.extend(TRIG_FAULTS.iter().map(Some));
    let results = jobs::map(&items, |fault| {
        let mut planted = sources.clone();
        if let Some(fault) = fault {
            let source = planted
                .iter_mut()
                .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
                .expect("the file");
            let count = source.1.matches(fault.find).count();
            if count != 1 {
                return Err(format!(
                    "{}: the text to replace occurs {count} times",
                    fault.name
                ));
            }
            source.1 = source.1.replace(fault.find, fault.replace);
        }
        Ok(trig_caught_by(&planted, &image))
    });
    std::panic::set_hook(hook);
    let mut missed = Vec::new();
    for (fault, result) in items.iter().zip(results) {
        match (fault, result) {
            (None, Ok(None)) => println!("control: the unmodified TRIGGERS=2 core passes"),
            (None, Ok(Some(by))) => missed.push(format!("the unmodified core fails: {by}")),
            (Some(f), Ok(Some(by))) => println!("{}: caught by {by}", f.name),
            (Some(f), Ok(None)) => missed.push(format!("{}: no program noticed", f.name)),
            (_, Err(why)) => missed.push(why),
        }
    }
    assert!(
        missed.is_empty(),
        "trigger faults not caught:\n{}",
        missed.join("\n")
    );
}

// ---------------------------------------------------------------------------
// The hart side of the External Debug Module, built with DEBUG = 1 (and
// TRIGGERS = 2 for the trigger-into-debug case), driven over the DMI by the
// bench as a DTM would. Covers: halt via haltreq and dmstatus; an abstract
// GPR and CSR read/write while halted; dpc redirect and resume; entry via a
// dcsr-selected EBREAK (cause 1); program-buffer execution modifying a GPR;
// and a trigger with action 1 entering debug (cause 2). The abstract CSR
// write of tdata* in the trigger case runs in the program buffer, which also
// shows an arbitrary CSR reached that way.
// ---------------------------------------------------------------------------

const A_DATA0: u64 = 0x04;
const A_DATA1: u64 = 0x05;
const A_DMCONTROL: u64 = 0x10;
const A_DMSTATUS: u64 = 0x11;
const A_ABSTRACTCS: u64 = 0x16;
const A_COMMAND: u64 = 0x17;
const A_PROGBUF0: u64 = 0x20;
const DMACTIVE: u64 = 1;
const HALTREQ: u64 = 1 << 31;
const RESUMEREQ: u64 = 1 << 30;

fn areg_cmd(write: bool, transfer: bool, postexec: bool, size: u64, regno: u64) -> u64 {
    (size << 20)
        | (u64::from(postexec) << 18)
        | (u64::from(transfer) << 17)
        | (u64::from(write) << 16)
        | (regno & 0xFFFF)
}

fn gpr(n: u64) -> u64 {
    0x1000 + n
}

fn dbg_image(tools: &Tools) -> bench::Image {
    let dir = bench::root().join("tests/rv64imac_bench/sv39");
    let scratch = bench::scratch("dbg");
    let image = bench::build(
        tools,
        "rv64imac",
        &dir.join("dbgtest.S"),
        &[],
        std::slice::from_ref(&dir),
        &dir.join("link.ld"),
        &scratch.join("dbg.elf"),
    )
    .unwrap_or_else(|e| panic!("dbgtest.S: {e}"));
    let _ = fs::remove_dir_all(&scratch);
    image
}

fn halted(b: &mut Bench<'_>) -> bool {
    (b.dmi_read(A_DMSTATUS) >> 9) & 1 == 1
}

fn dm_activate(b: &mut Bench<'_>) {
    b.dmi_write(A_DMCONTROL, DMACTIVE);
}

fn dm_halt(b: &mut Bench<'_>) {
    b.dmi_write(A_DMCONTROL, DMACTIVE | HALTREQ);
    for _ in 0..200 {
        if halted(b) {
            return;
        }
    }
    panic!("the hart never halted");
}

fn dm_resume(b: &mut Bench<'_>) {
    b.dmi_write(A_DMCONTROL, DMACTIVE | RESUMEREQ);
}

fn dm_wait_rehalt(b: &mut Bench<'_>) {
    for _ in 0..400 {
        if halted(b) {
            return;
        }
    }
    panic!("the hart never halted again");
}

fn dm_wait_idle(b: &mut Bench<'_>) -> u64 {
    for _ in 0..400 {
        let cs = b.dmi_read(A_ABSTRACTCS);
        if (cs >> 12) & 1 == 0 {
            return (cs >> 8) & 7;
        }
    }
    panic!("the abstract command never finished");
}

fn dm_write_gpr(b: &mut Bench<'_>, n: u64, v: u64) {
    b.dmi_write(A_DATA0, v & 0xFFFF_FFFF);
    b.dmi_write(A_DATA1, v >> 32);
    b.dmi_write(A_COMMAND, areg_cmd(true, true, false, 3, gpr(n)));
    assert_eq!(dm_wait_idle(b), 0, "a GPR write should not error");
}

fn dm_read_gpr(b: &mut Bench<'_>, n: u64) -> u64 {
    b.dmi_write(A_COMMAND, areg_cmd(false, true, false, 3, gpr(n)));
    assert_eq!(dm_wait_idle(b), 0, "a GPR read should not error");
    b.dmi_read(A_DATA0) | (b.dmi_read(A_DATA1) << 32)
}

fn dm_write_csr(b: &mut Bench<'_>, csr: u64, v: u64) {
    b.dmi_write(A_DATA0, v & 0xFFFF_FFFF);
    b.dmi_write(A_DATA1, v >> 32);
    b.dmi_write(A_COMMAND, areg_cmd(true, true, false, 3, csr));
    assert_eq!(dm_wait_idle(b), 0, "a CSR write should not error");
}

fn dm_read_csr(b: &mut Bench<'_>, csr: u64) -> u64 {
    b.dmi_write(A_COMMAND, areg_cmd(false, true, false, 3, csr));
    assert_eq!(dm_wait_idle(b), 0, "a CSR read should not error");
    b.dmi_read(A_DATA0) | (b.dmi_read(A_DATA1) << 32)
}

fn run_dbg_scenarios(sources: &[(String, String)], image: &bench::Image) {
    let dbg_done = image.symbol("dbg_done").expect("dbg_done");
    let ebrk_here = image.symbol("ebrk_here").expect("ebrk_here");
    let trig_here = image.symbol("trig_here").expect("trig_here");
    let design = bench::design(sources, &[("DEBUG", "1".to_owned())]);

    // A: halt, abstract GPR and CSR access, dpc redirect, resume.
    {
        let mut b = Bench::new(&design, RAM_DWORDS, 0, 0x5EED);
        b.load_bytes(&image.bytes);
        b.idle(60);
        dm_activate(&mut b);
        assert!(
            !halted(&mut b),
            "the hart should be running before a haltreq"
        );
        dm_halt(&mut b);
        assert!(halted(&mut b), "the hart should be halted after a haltreq");

        dm_write_gpr(&mut b, 10, 0xDEAD_BEEF_0000_0042);
        assert_eq!(
            dm_read_gpr(&mut b, 10),
            0xDEAD_BEEF_0000_0042,
            "an abstract GPR write then read should round-trip"
        );
        dm_write_csr(&mut b, 0x7b2, 0x0123_4567_89AB_CDEF); // dscratch0
        assert_eq!(
            dm_read_csr(&mut b, 0x7b2),
            0x0123_4567_89AB_CDEF,
            "an abstract CSR write then read should round-trip"
        );
        // dpc -> dbg_done, which halts with a0 (the value just written).
        dm_write_csr(&mut b, 0x7b1, dbg_done);
        dm_resume(&mut b);
        b.run_quiet(LIMIT).expect("the hart halts after resume");
        assert_eq!(
            b.halted,
            Some(0xDEAD_BEEF_0000_0042),
            "the halt value is the abstract-written a0"
        );
    }

    // B: entry on a dcsr-selected EBREAK (cause 1).
    {
        let mut b = Bench::new(&design, RAM_DWORDS, 0, 0x5EED);
        b.load_bytes(&image.bytes);
        b.idle(60);
        dm_activate(&mut b);
        dm_halt(&mut b);
        let dcsr = dm_read_csr(&mut b, 0x7b0);
        dm_write_csr(&mut b, 0x7b0, dcsr | (1 << 15)); // ebreakm
        dm_write_csr(&mut b, 0x7b1, ebrk_here); // dpc -> the ebreak
        dm_resume(&mut b);
        dm_wait_rehalt(&mut b);
        assert_eq!(
            (dm_read_csr(&mut b, 0x7b0) >> 6) & 7,
            1,
            "dcsr.cause should be 1 (ebreak)"
        );
        // Advance past the ebreak and finish.
        dm_write_csr(&mut b, 0x7b1, ebrk_here + 4);
        dm_resume(&mut b);
        b.run_quiet(LIMIT)
            .expect("the hart halts after the ebreak scenario");
    }

    // C: program-buffer execution (addi x5,x5,1 ; ebreak).
    {
        let mut b = Bench::new(&design, RAM_DWORDS, 0, 0x5EED);
        b.load_bytes(&image.bytes);
        b.idle(60);
        dm_activate(&mut b);
        dm_halt(&mut b);
        b.dmi_write(A_PROGBUF0, 0x0012_8293); // addi x5, x5, 1
        b.dmi_write(A_PROGBUF0 + 1, 0x0010_0073); // ebreak
        // transfer x5 = 0x100, then run the program buffer.
        b.dmi_write(A_DATA0, 0x100);
        b.dmi_write(A_DATA1, 0);
        b.dmi_write(A_COMMAND, areg_cmd(true, true, true, 3, gpr(5)));
        assert_eq!(
            dm_wait_idle(&mut b),
            0,
            "program-buffer execution should not error"
        );
        assert_eq!(
            dm_read_gpr(&mut b, 5),
            0x101,
            "the program buffer should have incremented x5"
        );
    }

    // D: a trigger with action 1 enters debug (cause 2). Build with triggers.
    {
        let design_t = bench::design(
            sources,
            &[("DEBUG", "1".to_owned()), ("TRIGGERS", "2".to_owned())],
        );
        let mut b = Bench::new(&design_t, RAM_DWORDS, 0, 0x5EED);
        b.load_bytes(&image.bytes);
        b.idle(60);
        dm_activate(&mut b);
        dm_halt(&mut b);
        // Arm trigger 0 for an execute match at trig_here, action 1 (debug),
        // dmode set — written from the program buffer, where dmode is
        // writable and tdata* are reachable.
        dm_write_gpr(&mut b, 6, trig_here);
        dm_write_gpr(&mut b, 7, 0x2800_0000_0000_1044); // type2|dmode|exec|m|action1
        b.dmi_write(A_PROGBUF0, 0x7A00_1073); // csrw tselect, x0
        b.dmi_write(A_PROGBUF0 + 1, 0x7A23_1073); // csrw tdata2, x6
        b.dmi_write(A_PROGBUF0 + 2, 0x7A13_9073); // csrw tdata1, x7
        b.dmi_write(A_PROGBUF0 + 3, 0x0010_0073); // ebreak
        b.dmi_write(A_COMMAND, areg_cmd(false, false, true, 3, 0));
        assert_eq!(
            dm_wait_idle(&mut b),
            0,
            "the trigger-setup program buffer should not error"
        );
        dm_write_csr(&mut b, 0x7b1, trig_here); // dpc -> trig_here
        dm_resume(&mut b);
        dm_wait_rehalt(&mut b);
        assert_eq!(
            (dm_read_csr(&mut b, 0x7b0) >> 6) & 7,
            2,
            "dcsr.cause should be 2 (trigger)"
        );
    }

    // E: Zkr's `seed` (0x015) from the debugger. An abstract read is a read
    // with no write, the one form Zkr forbids, and would show entropy no
    // access wiped: the DM refuses it (cmderr 3), as it does a write, and
    // neither consumes. The program buffer's `csrrw x5, seed, x0` is an M
    // access and consumes one value each time.
    {
        let design_z = bench::design(
            sources,
            &[("DEBUG", "1".to_owned()), ("EXT_ZKR", "1".to_owned())],
        );
        let mut b = Bench::new(&design_z, RAM_DWORDS, 0, 0x5EED);
        b.load_bytes(&image.bytes);
        b.idle(60);
        dm_activate(&mut b);
        dm_halt(&mut b);
        for write in [false, true] {
            b.dmi_write(A_COMMAND, areg_cmd(write, true, false, 3, 0x015));
            assert_eq!(
                dm_wait_idle(&mut b),
                3,
                "an abstract access of seed (write {write}) should be refused"
            );
            b.dmi_write(A_ABSTRACTCS, 7 << 8);
        }
        assert_eq!(b.seed_reads, 0, "an abstract access of seed consumed");
        b.dmi_write(A_PROGBUF0, 0x0150_12F3); // csrrw x5, seed, x0
        b.dmi_write(A_PROGBUF0 + 1, 0x0010_0073); // ebreak
        for n in 0..2 {
            b.dmi_write(A_COMMAND, areg_cmd(false, false, true, 3, 0));
            assert_eq!(
                dm_wait_idle(&mut b),
                0,
                "the program buffer's seed access should not error"
            );
            assert_eq!(
                dm_read_gpr(&mut b, 5),
                u64::from(bench::seed_value(n)),
                "the program buffer's access {n} of seed"
            );
            assert_eq!(
                b.seed_reads,
                n + 1,
                "each program-buffer access consumes once"
            );
        }
    }
}

#[test]
fn debug_hart_scenarios() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = dbg_image(&tools);
    run_dbg_scenarios(&sources, &image);
    println!("toolchain: {}", tools.version);
}

const DBG_FAULTS: &[Fault] = &[
    Fault {
        name: "a halt request never enters debug mode",
        file: "rv64imac.v",
        find: "wire enter_dbg = m_valid & ~dmode_r & ~m_busy & ~m_md",
        replace: "wire enter_dbg = 1'b0 & m_valid & ~dmode_r & ~m_busy & ~m_md",
    },
    Fault {
        name: "an abstract GPR read returns the wrong value",
        file: "rv64imac.v",
        find: "wire [63:0] dm_areg_rdata = areg_is_gpr ? dbg_gpr_rdata : csr_read;",
        replace: "wire [63:0] dm_areg_rdata = csr_read;",
    },
    Fault {
        // The read takes the register file's second port a clock ahead
        // (until 2026-12-12 an asynchronous read of its own).
        name: "an abstract GPR read is not taken on the read port",
        file: "rv64imac.v",
        find: "wire [4:0]  rf_ra2 = dbg_gpr_rd ? dbg_gpr_idx : d_rs2;",
        replace: "wire [4:0]  rf_ra2 = d_rs2;",
    },
    Fault {
        name: "resume does not restore the pc from dpc",
        file: "rv64imac.v",
        find: "assign dbg_target    = dbg_do_resume ? dpc_q",
        replace: "assign dbg_target    = dbg_do_resume ? 63'd0",
    },
    Fault {
        // Decided in X since 2026-12-14 (`x_ebk_dbg`), where it was M's.
        name: "a dcsr-selected EBREAK does not enter debug",
        file: "rv64imac.v",
        find: "wire x_ebk_dbg = x_ebreak & dbg_ebk_en;",
        replace: "wire x_ebk_dbg = 1'b0 & x_ebreak & dbg_ebk_en;",
    },
    Fault {
        name: "program-buffer execution never ends (no EBREAK)",
        file: "rv64imac.v",
        find: "wire pb_ebreak = dexec_r & m_valid & m_ebreak & ~m_busy;",
        replace: "wire pb_ebreak = 1'b0;",
    },
    Fault {
        name: "a trigger with action 1 does not enter debug",
        file: "rv64imac.v",
        find: "dcause_q <= trig_dbg ? 3'd2 : dbg_ebreak_sel ? 3'd1 : 3'd3;",
        replace: "dcause_q <= dbg_ebreak_sel ? 3'd1 : 3'd3;",
    },
    // The entry's own term for it, written on the matcher's register
    // since 2026-12-14 (`trig_dbg_q & ~irq_any`).
    Fault {
        name: "a trigger with action 1 never enters debug mode",
        file: "rv64imac.v",
        find: "(trig_dbg_q & ~irq_any)",
        replace: "1'b0",
    },
    Fault {
        name: "an abstract read reaches seed (EXT_ZKR=1)",
        file: "rv64imac.v",
        find: "12'hF14: csr_read = 64'd0;",
        replace: "12'hF14: csr_read = 64'd0;\n                    12'h015: csr_read = {32'd0, seed_r};",
    },
];

#[test]
fn debug_planted_faults_are_caught() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = dbg_image(&tools);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut items: Vec<Option<&Fault>> = vec![None];
    items.extend(DBG_FAULTS.iter().map(Some));
    let results = jobs::map(&items, |fault| {
        let mut planted = sources.clone();
        if let Some(fault) = fault {
            let source = planted
                .iter_mut()
                .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
                .expect("the file");
            let count = source.1.matches(fault.find).count();
            if count != 1 {
                return Err(format!("{}: the text occurs {count} times", fault.name));
            }
            source.1 = source.1.replace(fault.find, fault.replace);
        }
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_dbg_scenarios(&planted, &image)
        }))
        .is_err();
        Ok(caught)
    });
    std::panic::set_hook(hook);
    let mut missed = Vec::new();
    for (fault, result) in items.iter().zip(results) {
        match (fault, result) {
            (None, Ok(false)) => println!("control: the unmodified DEBUG=1 core passes"),
            (None, Ok(true)) => missed.push("the unmodified core fails the scenarios".to_owned()),
            (Some(f), Ok(true)) => println!("{}: caught", f.name),
            (Some(f), Ok(false)) => missed.push(format!("{}: not caught", f.name)),
            (_, Err(why)) => missed.push(why),
        }
    }
    assert!(
        missed.is_empty(),
        "debug faults not caught:\n{}",
        missed.join("\n")
    );
}

#[test]
fn planted_faults_are_caught() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let images = images(&tools);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut items: Vec<Option<&Fault>> = vec![None];
    items.extend(FAULTS.iter().map(Some));
    let results = jobs::map(&items, |fault| {
        let mut planted = sources.clone();
        if let Some(fault) = fault {
            let source = planted
                .iter_mut()
                .find(|(name, _)| name.ends_with(&format!("/{}", fault.file)))
                .expect("the file");
            let count = source.1.matches(fault.find).count();
            if count != 1 {
                return Err(format!("the text to replace occurs {count} times"));
            }
            source.1 = source.1.replace(fault.find, fault.replace);
        }
        Ok(caught_by(&planted, &images))
    });
    std::panic::set_hook(hook);
    let mut missed = Vec::new();
    for (fault, result) in items.iter().zip(results) {
        match (fault, result) {
            (None, Ok(None)) => println!("control: the unmodified core passes"),
            (None, Ok(Some(by))) => missed.push(format!("the unmodified core fails: {by}")),
            (Some(f), Ok(Some(by))) => println!("{}: caught by {by}", f.name),
            (Some(f), Ok(None)) => missed.push(format!("{}: no program noticed", f.name)),
            (_, Err(why)) => missed.push(why),
        }
    }
    assert!(
        missed.is_empty(),
        "faults the programs do not catch:\n{}",
        missed.join("\n")
    );
}

// ---------------------------------------------------------------------------
// A predicted jump into another page. The fetch keeps a registered
// translation across a redirect into its own page (`ft_same` in
// rv64imac.v); this is the case where it must not.
// ---------------------------------------------------------------------------

/// M mode maps virtual page 8 to physical page 5 and virtual page 9 to
/// physical page 7 (4 KiB pages, three levels: root at 0x10000, then
/// 0x11000, then 0x12000), and MRETs into S at virtual 0x9200, where a
/// JAL jumps back to virtual 0x8100. Physical 0x5100 halts with 0 (by an
/// ECALL from S, which M turns into the halt); physical 0x7100, which a
/// fetch through page 9's translation would read instead, halts with 1.
/// Any other trap halts with `0xBAD0_0000` and the cause.
const JUMP_PAGE: &str = r#"
    .section .text.start
    .globl _start
_start:
    la   t0, trap
    csrw mtvec, t0
    li   t0, 0x8000000000000010
    csrw satp, t0
    sfence.vma
    li   t0, 0x1800
    csrc mstatus, t0
    li   t0, 0x0800
    csrs mstatus, t0
    li   t0, 0x9200
    csrw mepc, t0
    mret
    .balign 4
trap:
    csrr t0, mcause
    li   t1, 9
    beq  t0, t1, 1f
    li   a0, 0xBAD00000
    or   a0, a0, t0
1:  li   t0, 0xF0000000
    sd   a0, 0(t0)
2:  j    2b

    .org 0x5100
    li   a0, 0
    ecall
    .org 0x7100
    li   a0, 1
    ecall
    .org 0x7200
    jal  x0, . - 0x1100
    .org 0x10000
    .dword 0x4401
    .org 0x11000
    .dword 0x4801
    .org 0x12040
    .dword 0x14CB
    .dword 0x1CCB
"#;

fn jump_page_image(tools: &Tools) -> Vec<u8> {
    let dir = bench::root().join("tests/rv64imac_bench/sv39");
    let scratch = bench::scratch("jump-page");
    let source = scratch.join("jump_page.S");
    fs::write(&source, JUMP_PAGE).expect("write jump_page.S");
    let image = bench::build(
        tools,
        "rv64imac",
        &source,
        &[],
        &[],
        &dir.join("link.ld"),
        &scratch.join("jump_page.elf"),
    )
    .unwrap_or_else(|e| panic!("jump_page.S: {e}"));
    let _ = fs::remove_dir_all(&scratch);
    image.bytes
}

#[test]
fn a_predicted_jump_into_another_page_is_translated() {
    let Some(sources) = bench::sources() else {
        return;
    };
    let Some(tools) = bench::tools() else { return };
    let image = jump_page_image(&tools);
    let mut planted = sources.clone();
    let core = planted
        .iter_mut()
        .find(|(name, _)| name.ends_with("/rv64imac.v"))
        .expect("the core");
    let find = ":                (d_tgt_same & q_f_same);";
    assert_eq!(core.1.matches(find).count(), 1, "the text to plant in");
    core.1 = core.1.replace(find, ":                1'b1;");
    let designs = jobs::map(&[&sources, &planted], |s| bench::design(s, &[]));
    for stalls in [0, 3] {
        assert_eq!(
            run_cfg(&designs[0], &image, stalls, false),
            Ok(0),
            "the unmodified core, up to {stalls} wait states"
        );
    }
    assert_eq!(
        run_cfg(&designs[1], &image, 0, false),
        Ok(1),
        "the core that keeps the fetch's translation across the jump"
    );
}
