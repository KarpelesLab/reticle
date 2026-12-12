//! `ip/cpu/rv64imac`'s standalone caches — `rv64imac_icache` and
//! `rv64imac_dcache` over the shared `rv64imac_cache` engine — on the
//! compiled simulator, driven as the core would drive them and backed by a
//! plain Rust doubleword memory.
//!
//! The caches are NOT yet wired into `rv64imac.v` (integration is a later,
//! deliberate step), so this is their only check. Each cache is alone on the
//! simulator: the test is the hart on the cache's hart-facing port and the
//! next-level memory on its memory-facing port, both ports the same
//! request/ready handshake the core uses — hold the request and its address
//! until a rising edge sees `*_ready`, and that edge is the transfer.
//!
//! | Test | What it proves |
//! |------|----------------|
//! | `the_dcache_is_transparent` | over long random read/write streams (hits, misses, line fills, conflicts and evictions, byte-lane writes and reads, cacheable and bypassed accesses), under 0..N random memory-side wait states and several geometries, every read returns what an uncached access would and every write lands in memory |
//! | `the_icache_is_transparent` | the same for the read-only instruction cache: every fetch returns the memory's doubleword across hits, misses and fills under random stalls |
//! | `a_write_hit_writes_through` | a store that hits reaches memory the same cycle the cache is told the store is done, so cache and memory never diverge |
//! | `byte_lanes_merge` | a sub-doubleword store changes only its lanes, in the cache and in memory, whether it hits or misses |
//! | `invalidate_drops_every_line` | after `inval` a read re-fills from memory, so a value changed behind the cache (self-modified code for the I-cache, a remap for the D-cache) is seen — the FENCE.I / SFENCE.VMA contract |
//! | `bypass_forwards_with_its_lanes` | an uncacheable access is forwarded to memory with its byte lanes unchanged and is never cached, so device read side effects and a reservation on a device doubleword behave as without the cache |
//! | `the_hart_side_handshake_is_the_cores` | the cache tolerates a request held for any number of cycles and answers only while one is up; the cache, as a requester to memory, never changes or withdraws a request before it is answered — both the core's own bus contract |
//! | `a_wrong_registered_hit_is_seen` | planted faults in the registered tag compare (`r_hit`): the hit never taken (seen as extra memory reads), the compare made on the tag before, or without the valid bit; and the D-cache's tags read a clock ahead (`EARLY`): X's read taken on whatever index it was made on, a request taken before either read was made on its index, and a fill writing one copy of the tags only, each seen |
//! | `the_arrays_infer_as_ram` | the tag and data arrays appear to the simulator as memories, not flattened flip-flops |
//!
//! What this would catch: a wrong tag compare, a stale line served after a
//! fill or a conflict, a byte-lane merge that touches the wrong bytes, a
//! write that never reaches memory, a fill that drops or reorders a
//! doubleword under memory stalls, a cache that answers without a request or
//! that moves a memory request mid-flight, and an `inval` that does not
//! clear a line. What it would not: anything about the as-yet-unwritten
//! splice into `rv64imac.v`, which the module headers specify for the later
//! round; and timing on a part, which nothing here measures.

#![cfg(all(feature = "verilog", feature = "sim"))]
#![allow(
    clippy::cast_possible_truncation,
    reason = "bus fields: every narrowing cast here is the width the bus has"
)]

use std::fs;
use std::path::PathBuf;

use reticle::diag::Diagnostics;
use reticle::ir::Design;
use reticle::logic::Logic;
use reticle::sim::NetHandle;
use reticle::sim::compiled::{CompileOptions, CompiledSim};
use reticle::source::SourceMap;
use reticle::verilog::{Dialect, ElabOptions, NoIncludes, elaborate, parse_source};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The shared engine plus one wrapper, or `None` (reason printed) when this
/// copy of the crate does not carry `ip/`.
fn sources(wrapper: &str) -> Option<Vec<(String, String)>> {
    let rels = [
        "ip/cpu/rv64imac/rtl/rv64imac_cache.v".to_owned(),
        format!("ip/cpu/rv64imac/rtl/{wrapper}.v"),
    ];
    let mut out = Vec::new();
    for rel in rels {
        match fs::read_to_string(root().join(&rel)) {
            Ok(text) => out.push((rel, text)),
            Err(_) => {
                println!("skipping: {rel} is not in this copy of the crate");
                return None;
            }
        }
    }
    Some(out)
}

/// Elaborates `top` from `srcs` with the geometry parameters.
fn build(top: &str, srcs: &[(String, String)], geom: &Geom) -> Design {
    let mut map = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut parsed = Vec::new();
    for (name, text) in srcs {
        let id = map.add(name.clone(), text).expect("the source fits");
        parsed.push(parse_source(
            &mut map,
            id,
            Dialect::Verilog2005,
            &mut NoIncludes,
            &mut diags,
        ));
    }
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    let options = ElabOptions::new(Dialect::Verilog2005)
        .with_top(top)
        .with_param("SETS", geom.sets.to_string())
        .with_param("WAYS", geom.ways.to_string())
        .with_param("LINE_WORDS", geom.line.to_string());
    let refs: Vec<_> = parsed.iter().collect();
    let design = elaborate(&refs, &options, &mut diags);
    assert!(!diags.has_errors(), "{}", diags.render(&map));
    design.unwrap_or_else(|| panic!("{top} produced no design"))
}

/// Cache geometry.
#[derive(Clone, Copy)]
struct Geom {
    sets: u32,
    ways: u32,
    line: u32,
}

/// xorshift64*, so a failure names a seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The lanes `be` selects, as a 64-bit mask.
fn mask_of(be: u64) -> u64 {
    let mut m = 0u64;
    for lane in 0..8 {
        if be >> lane & 1 == 1 {
            m |= 0xFFu64 << (lane * 8);
        }
    }
    m
}

const GARBAGE: u64 = 0xDEAD_BEEF_DEAD_BEEF;

/// A cache alone on the simulator with a doubleword memory behind it.
struct Cache<'d> {
    sim: CompiledSim<'d>,
    // Hart-facing (driven by the test).
    rst_n: NetHandle,
    inval: NetHandle,
    cacheable: Option<NetHandle>,
    req: NetHandle,
    we: Option<NetHandle>,
    be: Option<NetHandle>,
    addr: NetHandle,
    /// The D-cache's `dmem_xaddr`, the address the next request may carry,
    /// whose tags it reads a clock ahead (the I-cache has none).
    xaddr: Option<NetHandle>,
    wdata: Option<NetHandle>,
    ready: NetHandle,
    rdata: NetHandle,
    // Memory-facing (the test answers these).
    mem_req: NetHandle,
    mem_we: Option<NetHandle>,
    mem_be: Option<NetHandle>,
    mem_addr: NetHandle,
    mem_wdata: Option<NetHandle>,
    mem_ready: NetHandle,
    mem_rdata: NetHandle,
    /// The real memory the cache is a cache of.
    mem: Vec<u64>,
    stalls: u64,
    rng: Rng,
    wait: Option<u64>,
    held: Option<[u64; 4]>,
    /// Memory doubleword reads and writes the cache made.
    pub reads: u64,
    pub writes: u64,
    /// Whether the last memory read asked for all eight lanes.
    pub last_be: u64,
}

impl<'d> Cache<'d> {
    fn new(design: &'d Design, prefix: &str, mem: Vec<u64>, stalls: u64, seed: u64) -> Cache<'d> {
        let sim = CompiledSim::new(
            design,
            CompileOptions {
                zero_init: true,
                ..CompileOptions::default()
            },
        )
        .unwrap_or_else(|problems| {
            let why: Vec<String> = problems
                .iter()
                .map(|p| format!("{}: {}", p.object, p.reason))
                .collect();
            panic!("not eligible for compiled mode:\n  {}", why.join("\n  "))
        });
        let top = sim.top_name().to_owned();
        let net = |name: &str| {
            let path = format!("{top}.{name}");
            sim.net(&path).unwrap_or_else(|| panic!("no net {path}"))
        };
        let opt = |name: &str| sim.net(&format!("{top}.{name}"));
        let mut c = Cache {
            rst_n: net("rst_n"),
            inval: net("inval"),
            cacheable: opt("cacheable"),
            req: net(&format!("{prefix}_req")),
            we: opt(&format!("{prefix}_we")),
            be: opt(&format!("{prefix}_be")),
            addr: net(&format!("{prefix}_addr")),
            xaddr: opt(&format!("{prefix}_xaddr")),
            wdata: opt(&format!("{prefix}_wdata")),
            ready: net(&format!("{prefix}_ready")),
            rdata: net(&format!("{prefix}_rdata")),
            mem_req: net("mem_req"),
            mem_we: opt("mem_we"),
            mem_be: opt("mem_be"),
            mem_addr: net("mem_addr"),
            mem_wdata: opt("mem_wdata"),
            mem_ready: net("mem_ready"),
            mem_rdata: net("mem_rdata"),
            sim,
            mem,
            stalls,
            rng: Rng(seed | 1),
            wait: None,
            held: None,
            reads: 0,
            writes: 0,
            last_be: 0,
        };
        c.reset();
        c
    }

    fn set(&mut self, h: NetHandle, width: u32, value: u64) {
        self.sim.set(h, Logic::from_u64(value, width));
    }
    fn get(&mut self, h: NetHandle) -> u64 {
        self.sim.get(h).to_u64().expect("two-state")
    }

    fn reset(&mut self) {
        self.set(self.rst_n, 1, 0);
        self.set(self.req, 1, 0);
        self.set(self.inval, 1, 0);
        if let Some(h) = self.cacheable {
            self.set(h, 1, 1);
        }
        self.set(self.mem_ready, 1, 0);
        self.set(self.mem_rdata, 64, 0);
        self.sim.step();
        self.sim.step();
        self.set(self.rst_n, 1, 1);
    }

    fn rd_mem(&self, a: u64) -> u64 {
        self.mem[(a >> 3) as usize]
    }
    fn wr_mem(&mut self, a: u64, data: u64, be: u64) {
        let m = mask_of(be);
        let cell = &mut self.mem[(a >> 3) as usize];
        *cell = (*cell & !m) | (data & m);
    }

    /// Answers the memory port if it is asking, then takes one clock edge.
    /// Returns whether the hart port held `ready`, and the data it offered,
    /// as sampled the instant before the edge — that edge being the hart
    /// transfer when `ready` was high.
    #[allow(
        clippy::too_many_arguments,
        reason = "one argument per hart-side bus signal, which is clearest here"
    )]
    fn tick(
        &mut self,
        req: bool,
        inval: bool,
        we: bool,
        be: u64,
        addr: u64,
        wdata: u64,
        cacheable: bool,
    ) -> (bool, u64) {
        self.set(self.req, 1, u64::from(req));
        self.set(self.inval, 1, u64::from(inval));
        self.set(self.addr, 64, addr);
        // The core gives X's address, which is the next request's when X
        // holds an access and anything at all when it does not: here the
        // request's own, or now and then a random one, so that both of the
        // D-cache's tag reads (on this address, and on the request's own a
        // clock later) are taken.
        if let Some(h) = self.xaddr {
            let x = if self.rng.below(4) == 0 {
                self.rng.next() & !7
            } else {
                addr
            };
            self.set(h, 64, x);
        }
        if let Some(h) = self.we {
            self.set(h, 1, u64::from(we));
        }
        if let Some(h) = self.be {
            self.set(h, 8, be);
        }
        if let Some(h) = self.wdata {
            self.set(h, 64, wdata);
        }
        if let Some(h) = self.cacheable {
            self.set(h, 1, u64::from(cacheable));
        }

        // Serve the memory side.
        let m_req = self.get(self.mem_req) != 0;
        if m_req {
            let m_we = self.mem_we.is_some_and(|h| self.get(h) != 0);
            let m_be = self.mem_be.map_or(0xFF, |h| self.get(h));
            let m_addr = self.get(self.mem_addr);
            let m_wdata = self.mem_wdata.map_or(0, |h| self.get(h));
            assert_eq!(m_addr & 7, 0, "mem_addr is doubleword aligned");

            let left = self.wait.unwrap_or_else(|| {
                if self.stalls == 0 {
                    0
                } else {
                    self.rng.below(self.stalls + 1)
                }
            });
            let grant = left == 0;
            let shape = [m_addr, u64::from(m_we), m_be, m_wdata];
            if let Some(held) = self.held {
                assert_eq!(held, shape, "the cache moved a memory request mid-flight");
            }
            self.held = (!grant).then_some(shape);
            self.wait = if grant { None } else { Some(left - 1) };

            if grant {
                if m_we {
                    self.wr_mem(m_addr, m_wdata, m_be);
                    self.writes += 1;
                    self.set(self.mem_rdata, 64, 0);
                } else {
                    let d = self.rd_mem(m_addr);
                    self.reads += 1;
                    self.last_be = m_be;
                    self.set(self.mem_rdata, 64, d);
                }
                self.set(self.mem_ready, 1, 1);
            } else {
                self.set(self.mem_ready, 1, 0);
                self.set(self.mem_rdata, 64, GARBAGE);
            }
        } else {
            assert!(
                self.wait.is_none(),
                "a memory request was withdrawn unanswered"
            );
            self.held = None;
            self.set(self.mem_ready, 1, 0);
            self.set(self.mem_rdata, 64, GARBAGE);
        }

        let ready = self.get(self.ready) != 0;
        let rdata = self.get(self.rdata);
        self.sim.step();
        (ready, rdata)
    }

    /// One hart access, holding the request until the cache takes it.
    fn access(&mut self, we: bool, be: u64, addr: u64, wdata: u64, cacheable: bool) -> u64 {
        for _ in 0..10_000 {
            let (ready, rdata) = self.tick(true, false, we, be, addr, wdata, cacheable);
            if ready {
                return rdata;
            }
        }
        panic!("the cache never answered addr {addr:#x}");
    }

    fn read(&mut self, addr: u64) -> u64 {
        self.access(false, 0xFF, addr, 0, true)
    }
    fn write(&mut self, addr: u64, data: u64, be: u64) {
        self.access(true, be, addr, data, true);
    }

    /// An idle cycle: no request must bring no answer.
    fn idle(&mut self) {
        let (ready, _) = self.tick(false, false, false, 0xFF, 0, 0, true);
        assert!(!ready, "the cache answered with no request up");
    }

    /// Clear every line while idle (FENCE.I / SFENCE.VMA).
    fn flush(&mut self) {
        let (ready, _) = self.tick(false, true, false, 0xFF, 0, 0, true);
        assert!(!ready, "invalidate answered a request");
    }
}

const DWORDS: usize = 4096;

/// A memory full of per-doubleword pseudo-random bytes.
fn seeded_mem(seed: u64) -> Vec<u64> {
    let mut rng = Rng(seed | 1);
    (0..DWORDS).map(|_| rng.next()).collect()
}

const DGEOMS: [Geom; 3] = [
    Geom {
        sets: 64,
        ways: 2,
        line: 4,
    }, // the default
    Geom {
        sets: 16,
        ways: 1,
        line: 2,
    }, // direct mapped, short line
    Geom {
        sets: 8,
        ways: 4,
        line: 8,
    }, // four ways, long line
];

/// One random read/write stream through a D-cache built from `design`:
/// the memory reads it made if every read was what an uncached memory
/// returns and every write landed, otherwise the first disagreement.
fn dcache_stream(design: &Design, geom: Geom, stalls: u64, accesses: u32) -> Result<u64, String> {
    let seed = 0xD00D_0000 ^ (u64::from(geom.sets) << 8) ^ (stalls << 1);
    let at = format!(
        "geom {}/{}/{}, stalls {stalls}, seed {seed:#x}",
        geom.sets, geom.ways, geom.line
    );
    let mem = seeded_mem(seed);
    // The reference: an ideal uncached memory, kept beside the cache's.
    let mut reference = mem.clone();
    let mut c = Cache::new(design, "dmem", mem, stalls, seed);
    let mut rng = Rng(seed);
    // Draw addresses from a small set so conflicts and evictions bite.
    for _ in 0..accesses {
        let addr = (rng.below(96) << 3) & !7;
        let cacheable = rng.below(4) != 0; // a quarter are bypassed
        if rng.below(3) == 0 {
            // A naturally aligned write of 1, 2, 4 or 8 bytes.
            let be = match rng.below(4) {
                0 => 0x01u64 << rng.below(8),
                1 => 0x03u64 << (2 * rng.below(4)),
                2 => {
                    if rng.below(2) == 0 {
                        0x0F
                    } else {
                        0xF0
                    }
                }
                _ => 0xFF,
            };
            let wdata = rng.next();
            c.write(addr, wdata, be);
            // The store lands in the reference whether cached or not.
            let m = mask_of(be);
            reference[(addr >> 3) as usize] = (reference[(addr >> 3) as usize] & !m) | (wdata & m);
            // And in the cache's own memory, always (write-through).
            if c.rd_mem(addr) != reference[(addr >> 3) as usize] {
                return Err(format!("write-through diverged at {addr:#x} ({at})"));
            }
        } else {
            let got = c.access(false, 0xFF, addr, 0, cacheable);
            if got != reference[(addr >> 3) as usize] {
                return Err(format!("read at {addr:#x} not transparent ({at})"));
            }
        }
        if rng.below(5) == 0 {
            c.idle();
        }
    }
    // Everything the hart wrote is in memory.
    if c.mem != reference {
        return Err(format!(
            "memory not equal to the reference at the end ({at})"
        ));
    }
    Ok(c.reads)
}

#[test]
fn the_dcache_is_transparent() {
    let Some(srcs) = sources("rv64imac_dcache") else {
        return;
    };
    for geom in DGEOMS {
        let design = build("rv64imac_dcache", &srcs, &geom);
        for stalls in [0u64, 1, 3] {
            if let Err(why) = dcache_stream(&design, geom, stalls, 4000) {
                panic!("{why}");
            }
        }
    }
}

/// Planted faults in the registered hit (`r_hit`): the tags are compared on
/// the request's address in the clock it is taken, and the answer kept for
/// LOOK. Each fault below is a way that register could be wrong, and the
/// random stream must see each one, as a read or write that is not
/// transparent or, for a fault that only loses hits, as more memory reads
/// than the cache as written makes: the hit not taken at all, the compare
/// made on the tag of the request before (`r_addr`) rather than the one
/// being taken, and the valid bit left out of it. And, since the D-cache
/// reads its tags out of block RAM a clock ahead (`EARLY`, 2026-12-12; the
/// compare was on `tag_mem[live_index]` before, and the second fault was
/// planted there): X's read taken whatever index it was made on, a request
/// taken before either read was made on its index, and a fill writing one
/// of the two copies of the tags only.
#[test]
fn a_wrong_registered_hit_is_seen() {
    let Some(srcs) = sources("rv64imac_dcache") else {
        return;
    };
    // Every geometry: in the default one the stream's addresses share one
    // tag, so only the smaller ones compare tags that differ.
    let mut reads = Vec::new();
    for geom in DGEOMS {
        let good = build("rv64imac_dcache", &srcs, &geom);
        for stalls in [0u64, 1] {
            let n = dcache_stream(&good, geom, stalls, 4000).expect("the cache as written");
            reads.push((geom, stalls, n));
        }
    }
    let faults = [
        (
            "the hit never taken",
            "                        r_hit   <= way_hit_live;\n",
            "",
        ),
        (
            "the tags compared with the request before's",
            "& (tag_live == live_tag);",
            "& (tag_live == r_tag);",
        ),
        (
            "the valid bit left out of the compare",
            "= vld[live_index]\n",
            "= 1'b1\n",
        ),
        (
            "X's tags taken whatever index they were read on",
            "use_a   = (EARLY != 0) & (pa_idx == live_index);",
            "use_a   = (EARLY != 0);",
        ),
        (
            "a request taken before its tags are read",
            "tags_ok = (EARLY == 0) | use_a | (pb_idx == live_index);",
            "tags_ok = 1'b1;",
        ),
        (
            "a fill writing the live read's copy of the tags only",
            "if (wr_fill & fill_last) tag_a[index] <= r_tag;",
            "",
        ),
        (
            "a fill writing X's copy of the tags only",
            "if (wr_fill & fill_last) tag_b[index] <= r_tag;",
            "",
        ),
    ];
    for (what, from, to) in faults {
        let mut broken = srcs.clone();
        let engine = broken
            .iter_mut()
            .find(|(name, _)| name.ends_with("rv64imac_cache.v"))
            .expect("the engine source");
        let text = engine.1.replace(from, to);
        assert_ne!(text, engine.1, "{what}: the text to break was not found");
        engine.1 = text;
        let seen = reads.iter().any(|&(geom, stalls, good_reads)| {
            let design = build("rv64imac_dcache", &broken, &geom);
            dcache_stream(&design, geom, stalls, 4000) != Ok(good_reads)
        });
        assert!(seen, "{what}: the D-cache behaved as written");
    }
}

#[test]
fn the_icache_is_transparent() {
    let Some(srcs) = sources("rv64imac_icache") else {
        return;
    };
    for geom in DGEOMS {
        let design = build("rv64imac_icache", &srcs, &geom);
        for stalls in [0u64, 2] {
            let seed = 0x1CAC_0000 ^ (u64::from(geom.ways) << 8) ^ stalls;
            let mem = seeded_mem(seed);
            let reference = mem.clone();
            let mut c = Cache::new(&design, "imem", mem, stalls, seed);
            let mut rng = Rng(seed);
            for _ in 0..3000 {
                let addr = (rng.below(96) << 3) & !7;
                let got = c.read(addr);
                assert_eq!(
                    got,
                    reference[(addr >> 3) as usize],
                    "fetch at {addr:#x} not transparent (geom {}/{}/{}, stalls {stalls})",
                    geom.sets,
                    geom.ways,
                    geom.line
                );
                if rng.below(5) == 0 {
                    c.idle();
                }
            }
            // The I-cache never writes to memory.
            assert_eq!(c.writes, 0, "the instruction cache wrote to memory");
            // Fills read whole doublewords.
            assert_eq!(c.last_be, 0xFF, "a fill read fewer than eight lanes");
        }
    }
}

#[test]
fn a_write_hit_writes_through() {
    let Some(srcs) = sources("rv64imac_dcache") else {
        return;
    };
    let geom = DGEOMS[0];
    let design = build("rv64imac_dcache", &srcs, &geom);
    let mem = seeded_mem(1);
    let mut c = Cache::new(&design, "dmem", mem, 0, 7);
    let addr = 0x40;
    // Bring the line in, then store a word that hits it.
    let _ = c.read(addr);
    let before = c.writes;
    c.write(addr, 0x0123_4567_89AB_CDEF, 0xFF);
    assert_eq!(c.writes, before + 1, "a write hit did not reach memory");
    assert_eq!(
        c.rd_mem(addr),
        0x0123_4567_89AB_CDEF,
        "memory did not take the store"
    );
    // And the cache now returns it from the updated line.
    assert_eq!(
        c.read(addr),
        0x0123_4567_89AB_CDEF,
        "the line was not updated on a write hit"
    );
}

#[test]
fn byte_lanes_merge() {
    let Some(srcs) = sources("rv64imac_dcache") else {
        return;
    };
    let geom = DGEOMS[0];
    let design = build("rv64imac_dcache", &srcs, &geom);
    let mem = seeded_mem(2);
    let base = mem[(0x80 >> 3) as usize];
    let mut c = Cache::new(&design, "dmem", mem, 1, 11);
    let addr = 0x80;
    let _ = c.read(addr); // make it a write hit
    // Overwrite only lane 3 (the byte sits in its own lane, as a store does).
    c.write(addr, 0x0000_0000_AA00_0000, 0x08);
    let want = (base & !(0xFFu64 << 24)) | (0xAAu64 << 24);
    assert_eq!(
        c.read(addr),
        want,
        "a byte store touched the wrong lanes (hit)"
    );
    assert_eq!(
        c.rd_mem(addr),
        want,
        "memory lanes wrong after a byte store (hit)"
    );
    // A byte store that misses (different, uncached line).
    let addr2 = 0x800;
    let base2 = c.rd_mem(addr2);
    c.write(addr2, 0x0000_0000_0000_00BB, 0x01);
    let want2 = (base2 & !0xFFu64) | 0xBB;
    assert_eq!(
        c.rd_mem(addr2),
        want2,
        "memory lanes wrong after a byte store (miss)"
    );
    assert_eq!(
        c.read(addr2),
        want2,
        "a byte store that missed is not transparent"
    );
}

#[test]
fn invalidate_drops_every_line() {
    for (wrapper, prefix) in [("rv64imac_icache", "imem"), ("rv64imac_dcache", "dmem")] {
        let Some(srcs) = sources(wrapper) else {
            return;
        };
        let geom = DGEOMS[0];
        let design = build(wrapper, &srcs, &geom);
        let mem = seeded_mem(3);
        let mut c = Cache::new(&design, prefix, mem, 0, 5);
        let addr = 0x100;
        let first = c.read(addr);
        // Change memory behind the cache's back (a store the cache did not
        // see, or self-modified code), then confirm the stale line still hits.
        c.wr_mem(addr, first ^ 0xFFFF_FFFF_FFFF_FFFF, 0xFF);
        let fresh = c.rd_mem(addr);
        assert_eq!(
            c.read(addr),
            first,
            "a cached line should still read stale before inval"
        );
        // Invalidate, then the next read must re-fill the fresh value.
        c.flush();
        assert_eq!(
            c.read(addr),
            fresh,
            "{wrapper}: inval did not drop the line"
        );
    }
}

#[test]
fn bypass_forwards_with_its_lanes() {
    let Some(srcs) = sources("rv64imac_dcache") else {
        return;
    };
    let geom = DGEOMS[0];
    let design = build("rv64imac_dcache", &srcs, &geom);
    let mem = seeded_mem(4);
    let mut c = Cache::new(&design, "dmem", mem, 2, 9);
    let addr = 0x200;
    let want = c.rd_mem(addr);
    // An uncacheable read carries its own lanes to memory (a device decodes
    // them) and returns the doubleword.
    let got = c.access(false, 0x08, addr, 0, false);
    assert_eq!(got, want, "bypass read did not return memory");
    assert_eq!(
        c.last_be, 0x08,
        "bypass read did not forward its byte lanes"
    );
    // It is not cached: a store behind the cache is seen by the next read.
    c.wr_mem(addr, want ^ 1, 0xFF);
    assert_eq!(
        c.access(false, 0xFF, addr, 0, false),
        want ^ 1,
        "a bypassed read was served from a cache line"
    );
    // A bypassed write reaches memory and allocates nothing.
    let w = 0xCAFE_F00D_1234_5678;
    c.access(true, 0xFF, addr, w, false);
    assert_eq!(c.rd_mem(addr), w, "bypass write did not reach memory");
}

#[test]
fn the_hart_side_handshake_is_the_cores() {
    // The memory side's stability under random stalls is asserted every tick
    // in `Cache::tick`; here the hart side is held for a long, varying number
    // of cycles and the cache must answer only while a request is up and must
    // tolerate the hold.
    let Some(srcs) = sources("rv64imac_dcache") else {
        return;
    };
    let geom = DGEOMS[0];
    let design = build("rv64imac_dcache", &srcs, &geom);
    let mem = seeded_mem(6);
    let reference = mem.clone();
    // Heavy memory stalls stretch each access out, so the held request is
    // tested against many wait cycles.
    let mut c = Cache::new(&design, "dmem", mem, 6, 13);
    let mut rng = Rng(42);
    for _ in 0..500 {
        // A few idle cycles with no request: the cache must stay quiet.
        for _ in 0..rng.below(3) {
            c.idle();
        }
        let addr = (rng.below(96) << 3) & !7;
        let got = c.read(addr);
        assert_eq!(
            got,
            reference[(addr >> 3) as usize],
            "held read not transparent"
        );
    }
}

#[test]
fn the_arrays_infer_as_ram() {
    let Some(srcs) = sources("rv64imac_dcache") else {
        return;
    };
    let geom = DGEOMS[0];
    let design = build("rv64imac_dcache", &srcs, &geom);
    let sim = CompiledSim::new(
        &design,
        CompileOptions {
            zero_init: true,
            ..CompileOptions::default()
        },
    )
    .expect("compiled");
    let names: Vec<String> = sim.memories().into_iter().map(|(n, _)| n).collect();
    assert!(
        names.iter().any(|n| n.contains("data_mem")),
        "the data array was not inferred as a memory: {names:?}"
    );
    assert!(
        names.iter().any(|n| n.contains("tag_mem")),
        "the tag array was not inferred as a memory: {names:?}"
    );
}
