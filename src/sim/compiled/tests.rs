//! Unit tests for compiled fast mode: eligibility, lowering and running.
//!
//! The heavy correctness work lives in `tests/sim_compiled.rs`, which runs
//! the same design through both engines for thousands of random vectors.
//! What is here is the part that is awkward from outside: the individual
//! reasons a design is refused, and the shapes of program the lowering
//! produces.

use crate::ir::{Design, Polarity};
use crate::logic::Logic;
use crate::source::SourceMap;

use super::{CompileOptions, CompiledSim, Ineligible, Reason, check};

fn parse(text: &str) -> Design {
    let mut map = SourceMap::new();
    let file = map.add("t.rtl", text).unwrap();
    Design::parse_text(text, file).unwrap_or_else(|e| panic!("{e:?}"))
}

fn options() -> CompileOptions {
    CompileOptions {
        zero_init: true,
        ..CompileOptions::default()
    }
}

fn refuse(text: &str) -> Vec<Ineligible> {
    let design = parse(text);
    match check(&design, options()) {
        Ok(_) => panic!("expected the design to be refused"),
        Err(problems) => problems,
    }
}

fn has(problems: &[Ineligible], want: &Reason) -> bool {
    problems.iter().any(|p| &p.reason == want)
}

const COUNTER: &str = "\
module counter
  net %clk u1 wire
  net %rst u1 wire
  net %en u1 wire
  net %q u8 reg
  net %half u4 wire
  port clk in %clk
  port rst in %rst
  port en in %en
  port q out %q
  port half out %half
  assign %half = %q[7:4]
  process count seq posedge %clk
    if %rst
      %q <= 8'd0
    else
      if %en
        %q <= add(%q, 8'd1)
      end
    end
  end
end
";

#[test]
fn a_counter_compiles_and_counts() {
    let design = parse(COUNTER);
    let plan = check(&design, options()).unwrap();
    assert_eq!(plan.top_name(), "counter");
    assert_eq!(plan.clock_rising(), Some(true));
    assert_eq!(plan.state_nets().len(), 1);
    assert!(format!("{plan:?}").contains("counter"));
    let stats = plan.stats();
    assert_eq!(stats.registers, 1);
    assert_eq!(stats.state_bits, 8);
    assert!(stats.comb_ops > 0);
    assert!(!stats.to_string().is_empty());
    let mut sim = plan.compile();
    let rst = sim.net("counter.rst").unwrap();
    let en = sim.net("counter.en").unwrap();
    let q = sim.net("counter.q").unwrap();
    let half = sim.net("counter.half").unwrap();
    assert_eq!(sim.clock(), sim.net("counter.clk"));
    sim.set(rst, Logic::from_bool(true));
    sim.set(en, Logic::from_bool(true));
    sim.step();
    assert_eq!(sim.get(q).to_u64(), Some(0));
    sim.set(rst, Logic::from_bool(false));
    assert_eq!(sim.run_cycles(20), 20);
    assert_eq!(sim.get(q).to_u64(), Some(20));
    assert_eq!(sim.get(half).to_u64(), Some(1));
    assert_eq!(sim.time(), 21);
    // The enable holds the value.
    sim.set(en, Logic::from_bool(false));
    sim.run_cycles(5);
    assert_eq!(sim.get(q).to_u64(), Some(20));
    // Writing a register directly takes effect at the next settle.
    sim.set(q, Logic::from_u64(200, 8));
    assert_eq!(sim.get(q).to_u64(), Some(200));
    assert!(sim.is_settable(q));
    assert!(!sim.is_settable(half));
    assert!(sim.nets().len() >= 5);
    assert_eq!(sim.state_nets(), [("counter.q".to_owned(), q)]);
    assert_eq!(sim.instance_paths(), ["counter"]);
    assert_eq!(sim.net_name(q), "counter.q");
    assert!(format!("{sim:?}").contains("cycle"));
}

#[test]
fn constants_fold_and_subexpressions_are_shared() {
    let design = parse(
        "\
module folded
  net %clk u1 wire
  net %a u8 wire
  net %x u8 wire
  net %y u8 wire
  net %z u8 wire
  net %q u8 reg
  port clk in %clk
  port a in %a
  port q out %q
  assign %x = add(8'd2, 8'd3)
  assign %y = add(%a, %x)
  assign %z = add(%a, %x)
  process seq posedge %clk
    %q <= add(%y, %z)
  end
end
",
    );
    let plan = check(&design, options()).unwrap();
    // `add(2, 3)` folds away and `add(a, x)` is computed once, so the
    // combinational region holds a single add plus the driver copies.
    let adds = plan.stats().comb_ops;
    let mut sim = plan.compile();
    let a = sim.net("folded.a").unwrap();
    let x = sim.net("folded.x").unwrap();
    sim.set(a, Logic::from_u64(10, 8));
    sim.step();
    assert_eq!(sim.get(x).to_u64(), Some(5));
    assert_eq!(sim.get(sim.net("folded.q").unwrap()).to_u64(), Some(30));
    assert!(adds <= 4, "expected sharing, got {adds} ops");
}

#[test]
fn a_free_process_is_refused_by_name() {
    let problems = refuse(
        "\
module tb
  net %clk u1 reg
  process clkgen free
    wait for 8'd5
    %clk = not(%clk)
  end
end
",
    );
    assert!(has(&problems, &Reason::FreeProcess));
    assert!(problems[0].object.contains("clkgen"));
    assert!(problems[0].span.is_some());
    assert!(problems[0].to_string().contains("free-running"));
}

#[test]
fn latches_loops_and_tristate_are_named() {
    let problems = refuse(
        "\
module latch
  net %en u1 wire
  net %d u1 wire
  net %q u1 reg
  port en in %en
  port d in %d
  port q out %q
  process comb
    if %en
      %q = %d
    end
  end
end
",
    );
    assert!(has(&problems, &Reason::Latch));

    let problems = refuse(
        "\
module loop
  net %a u1 wire
  net %b u1 wire
  port a in %a
  assign %b = and(%b, %a)
end
",
    );
    assert!(has(&problems, &Reason::CombinationalLoop));

    let problems = refuse(
        "\
module tri
  net %a u4 wire
  net %en u1 wire
  net %y u4 wire
  port a in %a
  port en in %en
  port y out %y
  cell t0 tristate (a=%a, en=%en) -> (y=%y)
end
",
    );
    assert!(has(&problems, &Reason::Tristate));
}

/// Two clocks used to be refused outright (`SeveralClocks`); they run
/// now, each register moving only on its own clock's edges, and the two
/// together when both change in one call.
#[test]
fn two_clocks_each_move_their_own_registers() {
    let design = parse(
        "\
module two
  net %c1 u1 wire
  net %c2 u1 wire
  net %d u4 wire
  net %q1 u4 reg
  net %q2 u4 reg
  port c1 in %c1
  port c2 in %c2
  port d in %d
  port q1 out %q1
  port q2 out %q2
  process a seq posedge %c1
    %q1 <= %d
  end
  process b seq negedge %c2
    %q2 <= %q1
  end
end
",
    );
    let mut sim = CompiledSim::new(&design, options()).unwrap();
    let net = |sim: &CompiledSim<'_>, n: &str| sim.net(&format!("two.{n}")).unwrap();
    let (c1, c2, d, q1, q2) = (
        net(&sim, "c1"),
        net(&sim, "c2"),
        net(&sim, "d"),
        net(&sim, "q1"),
        net(&sim, "q2"),
    );
    assert_eq!(sim.clock(), None);
    assert_eq!(sim.clocks(), [(c1, Polarity::Pos), (c2, Polarity::Neg)]);
    let bit = Logic::from_bool;
    // No clock moved: nothing is taken.
    sim.set(d, Logic::from_u64(5, 4));
    assert!(sim.advance());
    assert_eq!(sim.get(q1).to_u64(), Some(0));
    // c1 rises: q1 takes d, q2 does not move.
    sim.set(c1, bit(true));
    sim.advance();
    assert_eq!(sim.get(q1).to_u64(), Some(5));
    assert_eq!(sim.get(q2).to_u64(), Some(0));
    // c2 rises, which is not q2's edge.
    sim.set(c2, bit(true));
    sim.advance();
    assert_eq!(sim.get(q2).to_u64(), Some(0));
    // c1 falls and c2 falls together, with a new d: q2 takes q1 as it
    // was before this slot, and q1 does not move.
    sim.set(d, Logic::from_u64(9, 4));
    sim.set(c1, bit(false));
    sim.set(c2, bit(false));
    sim.advance();
    assert_eq!(sim.get(q1).to_u64(), Some(5));
    assert_eq!(sim.get(q2).to_u64(), Some(5));
    // c1 rises, and c2 rises and falls again before the call: only the
    // last value counts, so q2 sees no edge.
    sim.set(c1, bit(true));
    sim.set(c2, bit(true));
    sim.set(c2, bit(false));
    sim.advance();
    assert_eq!(sim.get(q1).to_u64(), Some(9));
    assert_eq!(sim.get(q2).to_u64(), Some(5));
    // `step` on a design with two clocks is `advance`: no clock moved.
    sim.step();
    assert_eq!(sim.get(q2).to_u64(), Some(5));
    assert_eq!(sim.time(), 6);
}

/// Both edges of one net, in two processes and in one.
#[test]
fn both_edges_of_one_clock() {
    let design = parse(
        "\
module ddr
  net %c u1 wire
  net %d u4 wire
  net %r u4 reg
  net %f u4 reg
  net %n u4 reg
  port c in %c
  port d in %d
  port r out %r
  port f out %f
  port n out %n
  process rise seq posedge %c
    %r <= %d
  end
  process fall seq negedge %c
    %f <= %d
  end
  process both seq posedge %c, negedge %c
    %n <= add(%n, 4'd1)
  end
end
",
    );
    let mut sim = CompiledSim::new(&design, options()).unwrap();
    let net = |sim: &CompiledSim<'_>, n: &str| sim.net(&format!("ddr.{n}")).unwrap();
    let (c, d, r, f, n) = (
        net(&sim, "c"),
        net(&sim, "d"),
        net(&sim, "r"),
        net(&sim, "f"),
        net(&sim, "n"),
    );
    assert_eq!(sim.clocks(), [(c, Polarity::Pos), (c, Polarity::Neg)]);
    for (i, level) in [true, false, true, false].into_iter().enumerate() {
        let v = u64::try_from(i).unwrap() + 3;
        sim.set(d, Logic::from_u64(v, 4));
        sim.set(c, Logic::from_bool(level));
        sim.advance();
        let (want_r, want_f) = match i {
            0 => (3, 0),
            1 => (3, 4),
            2 => (5, 4),
            _ => (5, 6),
        };
        assert_eq!(sim.get(r).to_u64(), Some(want_r), "edge {i}");
        assert_eq!(sim.get(f).to_u64(), Some(want_f), "edge {i}");
        assert_eq!(sim.get(n).to_u64(), Some(v - 2), "edge {i}");
    }
}

#[test]
fn a_generated_clock_runs_in_a_second_round() {
    // A divider: `div` changes at the commit of `c`'s edge, and the event
    // simulator runs `b` after that commit in the same time slot. `b`
    // reads `cnt` directly, which has its new value then.
    let design = parse(
        "\
module gen
  net %c u1 wire
  net %div u1 reg
  net %cnt u4 reg
  net %q u4 reg
  port c in %c
  process a seq posedge %c
    %div <= not(%div)
    %cnt <= add(%cnt, 4'd1)
  end
  process b seq posedge %div
    %q <= %cnt
  end
end
",
    );
    let mut sim = CompiledSim::new(&design, options()).expect("a divider is taken");
    let c = sim.net("gen.c").unwrap();
    let q = sim.net("gen.q").unwrap();
    let mut seen = Vec::new();
    for _ in 0..4 {
        sim.set(c, Logic::from_bool(true));
        sim.advance();
        sim.set(c, Logic::from_bool(false));
        sim.advance();
        seen.push(sim.get(q).to_u64().unwrap());
    }
    // `div` rises at the first, third, ... edge of `c`, and `b` takes the
    // count that edge committed.
    assert_eq!(seen, [1, 1, 3, 3]);
}

#[test]
fn a_read_through_logic_at_a_generated_edge_is_refused() {
    // `b` reads `near`, logic on `a`'s register: whether the event
    // simulator gives it the old count or the new one depends on its
    // process order, so the compiled engine has no answer to copy.
    let problems = refuse(
        "\
module gen
  net %c u1 wire
  net %div u1 reg
  net %cnt u4 reg
  net %near u4 wire
  net %q u4 reg
  port c in %c
  assign %near = not(%cnt)
  process a seq posedge %c
    %div <= not(%div)
    %cnt <= add(%cnt, 4'd1)
  end
  process b seq posedge %div
    %q <= %near
  end
end
",
    );
    assert!(
        has(
            &problems,
            &Reason::GeneratedClock("gen.near, read on gen.div".into())
        ),
        "{problems:?}"
    );
    assert!(problems.iter().any(|p| p.object == "process gen.b"));

    // The same through a gate on a registered enable, with the read
    // logic on a memory's contents.
    let problems = refuse(
        "\
module gated
  net %c u1 wire
  net %en u1 reg
  net %g u1 wire
  net %q u4 reg
  net %d u1 wire
  net %peek u4 wire
  port c in %c
  port d in %d
  memory @mem 2 x u4
  assign %g = and(%c, %en)
  assign %peek = @mem[%d]
  process a seq posedge %c
    %en <= %d
  end
  process b seq posedge %g
    %q <= %peek
  end
end
",
    );
    assert!(
        has(
            &problems,
            &Reason::GeneratedClock("gated.peek, read on gated.g".into())
        ),
        "{problems:?}"
    );
}

#[test]
fn logic_on_its_own_registers_or_inputs_is_taken_at_a_generated_edge() {
    // `b`'s next state is logic on `b`'s own register and on an input:
    // neither changes before `div`'s edge in the slot, so nothing races.
    let design = parse(
        "\
module own
  net %c u1 wire
  net %d u4 wire
  net %div u1 reg
  net %q u4 reg
  net %next u4 wire
  port c in %c
  port d in %d
  assign %next = add(%q, %d)
  process a seq posedge %c
    %div <= not(%div)
  end
  process b seq posedge %div
    %q <= %next
  end
end
",
    );
    let plan = check(&design, options()).expect("logic on its own state is taken");
    assert_eq!(plan.clocks().len(), 2);
}

#[test]
fn unknown_state_needs_zero_init() {
    let design = parse(
        "\
module noreset
  net %clk u1 wire
  net %d u8 wire
  net %q u8 reg
  port clk in %clk
  port d in %d
  port q out %q
  process seq posedge %clk
    %q <= %d
  end
end
",
    );
    let problems = check(&design, CompileOptions::default()).unwrap_err();
    assert!(has(&problems, &Reason::UninitialisedState));
    assert!(check(&design, options()).is_ok());
}

#[test]
fn unknown_constants_and_calls_are_refused() {
    let problems = refuse(
        "\
module unk
  net %clk u1 wire
  net %q u4 reg
  port clk in %clk
  process seq posedge %clk
    %q <= 4'bx01z
  end
end
",
    );
    assert!(
        problems
            .iter()
            .any(|p| matches!(p.reason, Reason::UnknownConstant(_)))
    );

    let problems = refuse(
        "\
module call
  net %clk u1 wire
  net %q u64 reg
  port clk in %clk
  process seq posedge %clk
    %q <= call $time() as u64
  end
end
",
    );
    assert!(
        problems
            .iter()
            .any(|p| matches!(p.reason, Reason::UnsupportedExpression(_)))
    );
}

#[test]
fn timing_control_is_refused() {
    let problems = refuse(
        "\
module timed
  net %clk u1 wire
  net %d u1 wire
  net %q u1 reg
  port clk in %clk
  port d in %d
  process seq posedge %clk
    %q <= %d after 3 ns
  end
end
",
    );
    assert!(has(&problems, &Reason::TimingControl));
}

#[test]
fn a_case_becomes_a_priority_chain() {
    let design = parse(
        "\
module enc
  net %in u4 wire
  net %out u2 wire
  port in in %in
  port out out %out
  process encode comb
    casez %in
      when 4'b1zzz
        %out = 2'd3
      end
      when 4'b01zz
        %out = 2'd2
      end
      when 4'b001z
        %out = 2'd1
      end
      default
        %out = 2'd0
      end
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let input = sim.net("enc.in").unwrap();
    let out = sim.net("enc.out").unwrap();
    for (value, want) in [(0b1000u64, 3), (0b0100, 2), (0b0011, 1), (0b0001, 0)] {
        sim.set(input, Logic::from_u64(value, 4));
        assert_eq!(sim.get(out).to_u64(), Some(want), "in={value:04b}");
    }
    assert!(sim.clock().is_none());
    // A design with no clock still steps; the step only settles.
    assert!(sim.step());
    assert_eq!(sim.time(), 1);
}

#[test]
fn memories_read_old_and_commit_at_the_edge() {
    let design = parse(
        "\
module ram
  net %clk u1 wire
  net %we u1 wire
  net %addr u4 wire
  net %wdata u8 wire
  net %rdata u8 reg
  net %rom_out u8 wire
  port clk in %clk
  port we in %we
  port addr in %addr
  port wdata in %wdata
  port rdata out %rdata
  port rom_out out %rom_out
  memory @mem 16 x u8
  memory @rom 4 x u8
    init 8'd222 8'd173 8'd190 8'd239
  assign %rom_out = @rom[%addr[1:0]]
  process seq posedge %clk
    memwrite @mem[%addr] = %wdata enable %we
    %rdata <= @mem[%addr]
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let we = sim.net("ram.we").unwrap();
    let addr = sim.net("ram.addr").unwrap();
    let wdata = sim.net("ram.wdata").unwrap();
    let rdata = sim.net("ram.rdata").unwrap();
    let rom_out = sim.net("ram.rom_out").unwrap();
    let mem = sim.memory("ram.mem").unwrap();
    assert_eq!(sim.mem_len(mem), 16);
    sim.set(we, Logic::from_bool(true));
    sim.set(addr, Logic::from_u64(3, 4));
    sim.set(wdata, Logic::from_u64(77, 8));
    sim.step();
    // The read saw the old contents; the write landed at the commit.
    assert_eq!(sim.get(rdata).to_u64(), Some(0));
    assert_eq!(sim.get_mem(mem, 3).unwrap().to_u64(), Some(77));
    assert_eq!(sim.get(rom_out).to_u64(), Some(239));
    sim.set(we, Logic::from_bool(false));
    sim.step();
    assert_eq!(sim.get(rdata).to_u64(), Some(77));
    assert!(sim.set_mem(mem, 4, Logic::from_u64(9, 8)));
    assert!(!sim.set_mem(mem, 99, Logic::from_u64(9, 8)));
    assert_eq!(sim.get_mem(mem, 4).unwrap().to_u64(), Some(9));
    assert!(sim.get_mem(mem, 99).is_none());
    assert_eq!(sim.memories().len(), 2);
}

#[test]
fn display_and_finish_survive() {
    let design = parse(
        "\
module talky
  net %clk u1 wire
  net %go u1 wire
  net %q u8 reg
  port clk in %clk
  port go in %go
  process seq posedge %clk
    %q <= add(%q, 8'd1)
    if %go
      sys $display(\"q=%0d\", %q)
      finish
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let go = sim.net("talky.go").unwrap();
    sim.run_cycles(3);
    assert_eq!(sim.output(), "");
    sim.set(go, Logic::from_bool(true));
    sim.step();
    assert_eq!(sim.take_output(), "q=3\n");
    assert!(sim.finished());
    assert_eq!(sim.run_cycles(5), 0);
}

#[test]
fn an_immediate_assertion_reports() {
    let design = parse(
        "\
module checked
  net %clk u1 wire
  net %a u1 wire
  net %q u1 reg
  port clk in %clk
  port a in %a
  process seq posedge %clk
    assert error %a report \"a must hold\"
    %q <= %a
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let a = sim.net("checked.a").unwrap();
    sim.set(a, Logic::from_bool(true));
    sim.step();
    assert!(sim.messages().is_empty());
    sim.set(a, Logic::from_bool(false));
    sim.step();
    assert_eq!(sim.take_messages().error_count(), 1);
    assert_eq!(sim.take_output(), "Error: a must hold\n");
}

/// The reporting tasks print the line the event simulator prints, which
/// is xsim's (`testdata/sim/assert_tb.sv`): `Info:`, `Warning:`, `Error:`,
/// and `Fatal:` without `$fatal`'s finish number, which also ends the run.
/// A Verilog `$info` used to be an assertion of severity note and print
/// `Note:`, and the compiled mode printed no line at all. Would catch the
/// label taken from the severity again, the finish number printed, or the
/// line missing; would not catch a difference in the diagnostics, which
/// the two engines word differently.
#[test]
fn reports_print_what_the_event_simulator_prints() {
    let design = parse(
        "\
module loud
  net %clk u1 wire
  net %go u1 wire
  net %q u8 reg
  port clk in %clk
  port go in %go
  process seq posedge %clk
    %q <= add(%q, 8'd1)
    sys $info(\"i=%0d\", %q)
    if %go
      sys $warning(\"w\")
      sys $error()
      sys $fatal(32'd1, \"f=%0d\", %q)
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let go = sim.net("loud.go").unwrap();
    sim.step();
    assert_eq!(sim.take_output(), "Info: i=0\n");
    sim.set(go, Logic::from_bool(true));
    sim.step();
    assert_eq!(
        sim.take_output(),
        "Info: i=1\nWarning: w\nError: \nFatal: f=1\n"
    );
    assert!(sim.finished());
}

#[test]
fn hierarchy_and_initial_blocks_carry_through() {
    let design = parse(
        "\
top top

module adder
  net %a u4 wire
  net %b u4 wire
  net %y u4 wire
  port a in %a
  port b in %b
  port y out %y
  assign %y = add(%a, %b)
end

module top
  net %x u4 reg
  net %y u4 reg
  net %t u4 wire
  net %pair u8 wire
  instance u0 of adder (a=%x, b=%y, y=%t)
  assign %pair[3:0] = %t
  assign %pair[7:4] = %x
  process initial
    %x = 4'd1
    %y = 4'd2
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    assert_eq!(sim.instance_paths(), ["top", "top.u0"]);
    let pair = sim.net("top.pair").unwrap();
    assert_eq!(sim.get(pair).to_u64(), Some(0x13));
    // The child's port aliases the parent's net, so both names work.
    let inner = sim.net("top.u0.y").unwrap();
    assert_eq!(sim.get(inner).to_u64(), Some(3));
    assert_eq!(sim.design().modules.len(), 2);
}

#[test]
fn compiled_sim_new_is_check_plus_compile() {
    let design = parse(COUNTER);
    let sim = CompiledSim::new(&design, options()).unwrap();
    assert_eq!(sim.top_name(), "counter");
    assert_eq!(sim.stats().registers, 1);
    let broken = parse(
        "\
module broken
  net %en u1 wire
  net %d u1 wire
  net %q u1 reg
  port en in %en
  port d in %d
  process comb
    if %en
      %q = %d
    end
  end
end
",
    );
    let err = CompiledSim::new(&broken, options()).unwrap_err();
    assert!(!err.is_empty());
    assert_eq!(super::diagnose(&err).error_count(), err.len());
}

/// Values wider than a machine word exercise the carry-loop kernels and
/// the multi-word slot layout, which no corpus design does.
#[test]
fn values_wider_than_a_word_agree_with_the_event_simulator() {
    let design = parse(
        "\
module wide
  net %clk u1 wire
  net %a u96 wire
  net %b u96 wire
  net %sum u96 wire
  net %prod u96 wire
  net %top u32 wire
  net %acc u96 reg
  port clk in %clk
  port a in %a
  port b in %b
  port sum out %sum
  port prod out %prod
  port top out %top
  port acc out %acc
  assign %sum = add(%a, %b)
  assign %prod = mul(%a, %b)
  assign %top = %sum[95:64]
  process seq posedge %clk
    %acc <= add(%acc, %sum)
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let a = sim.net("wide.a").unwrap();
    let b = sim.net("wide.b").unwrap();
    // 2^64 - 1 in both operands: the sum carries into the second word and
    // the product fills all three.
    let big = Logic::parse_verilog("96'hffffffffffffffff").unwrap();
    sim.set(a, big.clone());
    sim.set(b, big.clone());
    let sum = sim.get(sim.net("wide.sum").unwrap());
    assert_eq!(sum, big.add(&big));
    let prod = sim.get(sim.net("wide.prod").unwrap());
    assert_eq!(prod, big.mul(&big));
    assert_eq!(
        sim.get(sim.net("wide.top").unwrap()),
        sum.slice(95, 64).resize(32)
    );
    sim.step();
    sim.step();
    let acc = sim.get(sim.net("wide.acc").unwrap());
    assert_eq!(acc, sum.add(&sum));
}

/// Signed operands, where the sign bit decides extension, ordering and
/// the sign of a division.
#[test]
fn signed_operators_keep_their_sign() {
    let design = parse(
        "\
module signs
  net %a s8 wire
  net %b s8 wire
  net %wide s16 wire
  net %quot s8 wire
  net %less u1 wire
  net %shifted s8 wire
  port a in %a
  port b in %b
  port wide out %wide
  port quot out %quot
  port less out %less
  port shifted out %shifted
  assign %wide = resize(%a, s16)
  assign %quot = div(%a, %b)
  assign %less = lt(%a, %b)
  assign %shifted = sshr(%a, 8'd2)
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let a = sim.net("signs.a").unwrap();
    let b = sim.net("signs.b").unwrap();
    sim.set(a, Logic::from_i64(-7, 8));
    sim.set(b, Logic::from_i64(2, 8));
    assert_eq!(sim.get(sim.net("signs.wide").unwrap()).to_i64(), Some(-7));
    assert_eq!(sim.get(sim.net("signs.quot").unwrap()).to_i64(), Some(-3));
    assert_eq!(sim.get(sim.net("signs.less").unwrap()).to_u64(), Some(1));
    assert_eq!(
        sim.get(sim.net("signs.shifted").unwrap()).to_i64(),
        Some(-2)
    );
    // Division by zero has no two-state answer; fast mode says zero.
    sim.set(b, Logic::zero(8));
    assert_eq!(sim.get(sim.net("signs.quot").unwrap()).to_u64(), Some(0));
}

/// A `for` loop is unrolled, so its trip count has to be static.
#[test]
fn loops_are_unrolled_when_their_bounds_are_static() {
    let design = parse(
        "\
module popcount
  net %in u8 wire
  net %count u4 reg
  net %i u4 var
  port in in %in
  port count out %count
  process sum comb
    %count = 4'd0
    for %i = 4'd0; lt(%i, 4'd8); %i = add(%i, 4'd1)
      %count = add(%count, resize(%in[%i], u4))
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let input = sim.net("popcount.in").unwrap();
    let count = sim.net("popcount.count").unwrap();
    for v in [0u64, 1, 0xFF, 0b1011_0110] {
        sim.set(input, Logic::from_u64(v, 8));
        let want = u64::from(v.count_ones());
        assert_eq!(sim.get(count).to_u64(), Some(want), "popcount of {v:#b}");
    }

    let problems = refuse(
        "\
module dynamic
  net %n u4 wire
  net %count u4 reg
  net %i u4 var
  port n in %n
  port count out %count
  process sum comb
    %count = 4'd0
    for %i = 4'd0; lt(%i, %n); %i = add(%i, 4'd1)
      %count = add(%count, 4'd1)
    end
  end
end
",
    );
    assert!(has(&problems, &Reason::DynamicLoopBound));
}

/// An asynchronous reset acts between edges, and what it feeds sees it
/// before the next one.
#[test]
fn asynchronous_resets_act_between_edges() {
    let design = parse(
        "\
module areset
  net %clk u1 wire
  net %rst_n u1 wire
  net %d u4 wire
  net %q u4 reg
  net %doubled u4 wire
  port clk in %clk
  port rst_n in %rst_n
  port d in %d
  port q out %q
  port doubled out %doubled
  assign %doubled = add(%q, %q)
  process seq posedge %clk async negedge %rst_n
    if lnot(%rst_n)
      %q <= 4'd0
    else
      %q <= %d
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let rst_n = sim.net("areset.rst_n").unwrap();
    let d = sim.net("areset.d").unwrap();
    let q = sim.net("areset.q").unwrap();
    let doubled = sim.net("areset.doubled").unwrap();
    sim.set(rst_n, Logic::from_bool(true));
    sim.set(d, Logic::from_u64(5, 4));
    sim.step();
    assert_eq!(sim.get(q).to_u64(), Some(5));
    // Asserting the reset clears the register without a clock edge, and
    // the logic it feeds sees that in the same cycle.
    sim.set(rst_n, Logic::from_bool(false));
    assert_eq!(sim.get(q).to_u64(), Some(0));
    assert_eq!(sim.get(doubled).to_u64(), Some(0));

    // A reset that comes out of combinational logic acts as soon as the
    // logic has settled. This was refused until the resets ran after the
    // settle rather than before it (`lower_async_resets`).
    let design = parse(
        "\
module gated
  net %clk u1 wire
  net %a u1 wire
  net %b u1 wire
  net %rst u1 wire
  net %d u4 wire
  net %q u4 reg
  port clk in %clk
  port a in %a
  port b in %b
  port d in %d
  port q out %q
  assign %rst = and(%a, %b)
  process seq posedge %clk async posedge %rst
    if %rst
      %q <= 4'd0
    else
      %q <= %d
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let a = sim.net("gated.a").unwrap();
    let b = sim.net("gated.b").unwrap();
    let d = sim.net("gated.d").unwrap();
    let q = sim.net("gated.q").unwrap();
    sim.set(d, Logic::from_u64(6, 4));
    sim.set(a, Logic::from_bool(true));
    sim.step();
    assert_eq!(sim.get(q).to_u64(), Some(6));
    sim.set(b, Logic::from_bool(true));
    assert_eq!(sim.get(q).to_u64(), Some(0), "cleared without an edge");
}

/// Cell-form designs go through the same lowering as the process form.
#[test]
fn the_cell_form_lowers_too() {
    let design = parse(
        "\
module cells
  net %clk u1 wire
  net %rst u1 wire
  net %en u1 wire
  net %q u4 wire
  net %inc u4 wire
  net %q_next u4 wire
  net %is2 u1 wire
  net %parity u1 wire
  net %all_set u1 wire
  net %any_set u1 wire
  port clk in %clk
  port rst in %rst
  port en in %en
  port q out %q
  port is2 out %is2
  port parity out %parity
  port all_set out %all_set
  port any_set out %any_set
  cell add0 add (a=%q, b=4'd1) -> (y=%inc)
  cell mux0 mux (a=%q, b=%inc, s=%en) -> (y=%q_next)
  cell ff0 dff pos arst pos 4'd0 (clk=%clk, d=%q_next, rst=%rst) -> (q=%q)
  cell eq0 eq (a=%q, b=4'd2) -> (y=%is2)
  cell rx0 rxor (a=%q) -> (y=%parity)
  cell ra0 rand (a=%q) -> (y=%all_set)
  cell ro0 ror (a=%q) -> (y=%any_set)
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let rst = sim.net("cells.rst").unwrap();
    let en = sim.net("cells.en").unwrap();
    let q = sim.net("cells.q").unwrap();
    sim.set(rst, Logic::from_bool(true));
    sim.set(en, Logic::from_bool(true));
    sim.step();
    assert_eq!(sim.get(q).to_u64(), Some(0));
    sim.set(rst, Logic::from_bool(false));
    sim.run_cycles(2);
    assert_eq!(sim.get(q).to_u64(), Some(2));
    assert_eq!(sim.get(sim.net("cells.is2").unwrap()).to_u64(), Some(1));
    assert_eq!(sim.get(sim.net("cells.parity").unwrap()).to_u64(), Some(1));
    // Three reductions of the same net: they share an operand, a width
    // and a signedness, so nothing but the operator distinguishes them
    // and sharing one for another would go unnoticed.
    assert_eq!(sim.get(sim.net("cells.all_set").unwrap()).to_u64(), Some(0));
    assert_eq!(sim.get(sim.net("cells.any_set").unwrap()).to_u64(), Some(1));
    // The asynchronous reset clears the flop between edges.
    sim.set(rst, Logic::from_bool(true));
    assert_eq!(sim.get(q).to_u64(), Some(0));
}

/// `$stop` pauses and the next run resumes, as in the event simulator.
#[test]
fn stop_pauses_and_resumes() {
    let design = parse(
        "\
module pauser
  net %clk u1 wire
  net %go u1 wire
  net %q u4 reg
  port clk in %clk
  port go in %go
  process seq posedge %clk
    %q <= add(%q, 4'd1)
    if %go
      stop
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let go = sim.net("pauser.go").unwrap();
    let q = sim.net("pauser.q").unwrap();
    sim.set(go, Logic::from_bool(true));
    assert_eq!(sim.run_cycles(5), 1);
    assert_eq!(sim.status(), crate::sim::Status::Stopped);
    assert_eq!(sim.get(q).to_u64(), Some(1));
    sim.set(go, Logic::from_bool(false));
    assert_eq!(sim.run_cycles(3), 3);
    assert_eq!(sim.get(q).to_u64(), Some(4));
}

/// Concatenations, replications and a computed part-select.
#[test]
fn concatenation_targets_are_split_by_width() {
    let design = parse(
        "\
module split
  net %in u12 wire
  net %hi u4 wire
  net %mid u4 wire
  net %lo u4 wire
  net %rep u12 wire
  net %part u4 wire
  net %off u4 wire
  port in in %in
  port off in %off
  port hi out %hi
  port mid out %mid
  port lo out %lo
  port rep out %rep
  port part out %part
  assign {%hi, %mid, %lo} = %in
  assign %rep = {3{%in[3:0]}}
  assign %part = %in[%off +: 4]
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let input = sim.net("split.in").unwrap();
    let off = sim.net("split.off").unwrap();
    sim.set(input, Logic::from_u64(0xABC, 12));
    sim.set(off, Logic::from_u64(4, 4));
    assert_eq!(sim.get(sim.net("split.hi").unwrap()).to_u64(), Some(0xA));
    assert_eq!(sim.get(sim.net("split.mid").unwrap()).to_u64(), Some(0xB));
    assert_eq!(sim.get(sim.net("split.lo").unwrap()).to_u64(), Some(0xC));
    assert_eq!(sim.get(sim.net("split.rep").unwrap()).to_u64(), Some(0xCCC));
    assert_eq!(sim.get(sim.net("split.part").unwrap()).to_u64(), Some(0xB));
    // An offset past the end reads zero rather than `x`.
    sim.set(off, Logic::from_u64(12, 4));
    assert_eq!(sim.get(sim.net("split.part").unwrap()).to_u64(), Some(0));
}

/// A reset synchroniser: one register's asynchronous reset drives
/// another's. The overrides have to be applied in dependency order, and
/// the process that depends is declared first here so source order would
/// get it wrong.
#[test]
fn a_reset_that_comes_from_a_register_is_applied_first() {
    let design = parse(
        "\
module chained
  net %clk u1 wire
  net %rst_n u1 wire
  net %d u4 wire
  net %sync_n u1 reg
  net %q u4 reg
  port clk in %clk
  port rst_n in %rst_n
  port d in %d
  port sync_n out %sync_n
  port q out %q
  process user seq posedge %clk async negedge %sync_n
    if lnot(%sync_n)
      %q <= 4'd0
    else
      %q <= %d
    end
  end
  process syncer seq posedge %clk async negedge %rst_n
    if lnot(%rst_n)
      %sync_n <= 1'd0
    else
      %sync_n <= 1'd1
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let rst_n = sim.net("chained.rst_n").unwrap();
    let d = sim.net("chained.d").unwrap();
    let q = sim.net("chained.q").unwrap();
    let sync_n = sim.net("chained.sync_n").unwrap();
    sim.set(rst_n, Logic::from_bool(true));
    sim.set(d, Logic::from_u64(9, 4));
    sim.run_cycles(3);
    assert_eq!(sim.get(sync_n).to_u64(), Some(1));
    assert_eq!(sim.get(q).to_u64(), Some(9));
    // Both registers clear in the same settle, without a clock edge.
    sim.set(rst_n, Logic::from_bool(false));
    assert_eq!(sim.get(sync_n).to_u64(), Some(0));
    assert_eq!(sim.get(q).to_u64(), Some(0));
}

/// Two asynchronous resets that reset each other. This used to be
/// refused, because the resets ran before the settle in an order computed
/// at compile time and there was none; they now run after it, as often as
/// forcing changes something, so the pair settles as the event simulator
/// settles it: from zero, each holds the other in reset.
#[test]
fn resets_that_reset_each_other_settle() {
    let design = parse(
        "\
module knot
  net %clk u1 wire
  net %a u1 reg
  net %b u1 reg
  port clk in %clk
  port a out %a
  port b out %b
  process pa seq posedge %clk async negedge %b
    if lnot(%b)
      %a <= 1'd0
    else
      %a <= 1'd1
    end
  end
  process pb seq posedge %clk async negedge %a
    if lnot(%a)
      %b <= 1'd0
    else
      %b <= 1'd1
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let a = sim.net("knot.a").unwrap();
    let b = sim.net("knot.b").unwrap();
    sim.run_cycles(3);
    assert_eq!(
        (sim.get(a).to_u64(), sim.get(b).to_u64()),
        (Some(0), Some(0))
    );
    assert!(!sim.finished());
    assert_eq!(sim.messages().error_count(), 0);
}

/// Resets that keep re-triggering each other between edges: `a` toggles
/// when `a ^ b` rises and `b` when it falls, so every force raises the
/// other's condition. The event simulator loops on this until its limit
/// of events a time slot; the compiled engine stops after one settle more
/// than there are resets and says why, rather than looping forever.
#[test]
fn resets_that_never_settle_end_the_run() {
    let design = parse(
        "\
module ring
  net %clk u1 wire
  net %a u1 reg
  net %b u1 reg
  net %x u1 wire
  net %y u1 wire
  port clk in %clk
  port a out %a
  port b out %b
  assign %x = xor(%a, %b)
  assign %y = not(%x)
  process pa seq posedge %clk async posedge %x
    if %x
      %a <= not(%a)
    end
  end
  process pb seq posedge %clk async posedge %y
    if %y
      %b <= not(%b)
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    sim.settle();
    assert!(sim.finished());
    assert_eq!(sim.messages().error_count(), 1);
    assert!(!sim.step(), "a finished run does not step");
}

/// A blocking assignment in a clocked process is a register update like
/// any other; the discriminator that decides whether to take the
/// non-blocking or the blocking result used to answer "non-blocking" for
/// a process that had only ever assigned blockingly, and the register
/// never moved.
#[test]
fn clocked_blocking_assignments_reach_the_register() {
    let design = parse(
        "\
module blocking
  net %clk u1 wire
  net %en u1 wire
  net %d u8 wire
  net %count u8 reg
  net %gated u8 reg
  net %t u8 var
  net %piped u8 reg
  port clk in %clk
  port en in %en
  port d in %d
  port count out %count
  port gated out %gated
  port piped out %piped
  process free_running seq posedge %clk
    %count = add(%count, 8'd1)
  end
  process guarded seq posedge %clk
    if %en
      %gated = %d
    end
  end
  process pipeline seq posedge %clk
    %t = add(%d, 8'd1)
    %piped <= %t
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let en = sim.net("blocking.en").unwrap();
    let d = sim.net("blocking.d").unwrap();
    let count = sim.net("blocking.count").unwrap();
    let gated = sim.net("blocking.gated").unwrap();
    let piped = sim.net("blocking.piped").unwrap();
    sim.set(d, Logic::from_u64(40, 8));
    sim.set(en, Logic::from_bool(false));
    sim.run_cycles(5);
    assert_eq!(sim.get(count).to_u64(), Some(5));
    assert_eq!(sim.get(gated).to_u64(), Some(0), "the enable holds it");
    assert_eq!(sim.get(piped).to_u64(), Some(41));
    sim.set(en, Logic::from_bool(true));
    sim.step();
    assert_eq!(sim.get(gated).to_u64(), Some(40));
    assert_eq!(sim.get(count).to_u64(), Some(6));
}

/// A clocked blocking write another clocked unit reads is a race in the
/// event simulator too; compiled mode has no process order to lose it to,
/// so it refuses.
#[test]
fn a_clocked_blocking_write_another_process_reads_is_refused() {
    let problems = refuse(
        "\
module race
  net %clk u1 wire
  net %d u4 wire
  net %t u4 reg
  net %q u4 reg
  port clk in %clk
  port d in %d
  port q out %q
  process p1 seq posedge %clk
    %t = %d
  end
  process p2 seq posedge %clk
    %q <= %t
  end
end
",
    );
    assert!(has(&problems, &Reason::BlockingRace));
}

/// Blocking and non-blocking assignments to one net inside one process
/// race with each other; which wins depends on where the partial write
/// lands, which a straight-line form cannot express.
#[test]
fn mixing_assignment_kinds_on_one_net_is_refused() {
    let problems = refuse(
        "\
module mixed
  net %clk u1 wire
  net %d u4 wire
  net %e u8 wire
  net %q u8 reg
  port clk in %clk
  port d in %d
  port e in %e
  port q out %q
  process p seq posedge %clk
    %q = %e
    %q[3:0] <= %d
  end
end
",
    );
    assert!(has(&problems, &Reason::MixedAssignment));
}

/// A write through a computed index names one element but not one the
/// completeness check can see, so every element it misses is latched —
/// which is what the event simulator does and what has to be reported.
#[test]
fn a_computed_index_does_not_count_as_driving_a_net() {
    let problems = refuse(
        "\
module scatter
  net %i u3 wire
  net %a u1 wire
  net %y u8 reg
  port i in %i
  port a in %a
  port y out %y
  process p comb
    %y[%i] = %a
  end
end
",
    );
    assert!(has(&problems, &Reason::Latch));

    let problems = refuse(
        "\
module scatter2
  net %i u3 wire
  net %a u1 wire
  net %y u8 wire
  port i in %i
  port a in %a
  port y out %y
  assign %y[%i] = %a
end
",
    );
    assert!(has(&problems, &Reason::PartiallyDriven));
}

/// Expression evaluation returns the taken arm of a select unchanged, so
/// arms that differ in width or signedness have no single result type.
#[test]
fn a_select_whose_arms_disagree_is_refused() {
    let problems = refuse(
        "\
module arms
  net %c u1 wire
  net %a s8 wire
  net %b u8 wire
  net %y s16 wire
  port c in %c
  port a in %a
  port b in %b
  port y out %y
  assign %y = resize(mux(%c, %a, %b), s16)
end
",
    );
    assert!(
        problems
            .iter()
            .any(|p| matches!(p.reason, Reason::UnsupportedExpression(_)))
    );
}

/// `**` takes its width from the base and its signedness from both
/// operands, so a signed base with an unsigned exponent is unsigned.
#[test]
fn a_power_is_signed_only_when_both_operands_are() {
    let design = parse(
        "\
module power
  net %a s8 wire
  net %b u4 wire
  net %y s16 wire
  net %z s16 wire
  net %e s4 wire
  port a in %a
  port b in %b
  port e in %e
  port y out %y
  port z out %z
  assign %y = resize(pow(%a, %b), s16)
  assign %z = resize(pow(%a, %e), s16)
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let a = sim.net("power.a").unwrap();
    let b = sim.net("power.b").unwrap();
    let e = sim.net("power.e").unwrap();
    sim.set(a, Logic::from_i64(-3, 8));
    sim.set(b, Logic::from_u64(3, 4));
    sim.set(e, Logic::from_i64(3, 4));
    // (-3)**3 = -27 = 8'he5. Unsigned exponent: the result is unsigned,
    // so widening it to 16 bits fills with zeros.
    assert_eq!(sim.get(sim.net("power.y").unwrap()).to_u64(), Some(0x00e5));
    // Signed exponent: the result is signed and the widening sign fills.
    assert_eq!(sim.get(sim.net("power.z").unwrap()).to_i64(), Some(-27));
}

/// A `case` harmonises the subject and the item to the wider of the two,
/// so a wide item is not truncated into a match and a narrow wildcard
/// does not turn the subject's high bits into don't-cares.
#[test]
fn case_items_are_sized_against_the_subject() {
    let design = parse(
        "\
module sized
  net %sub u4 wire
  net %wide u8 wire
  net %hit u2 reg
  net %zhit u2 reg
  port sub in %sub
  port wide in %wide
  port hit out %hit
  port zhit out %zhit
  process wide_item comb
    case %sub
      when 8'd17
        %hit = 2'd1
      end
      default
        %hit = 2'd0
      end
    end
  end
  process narrow_item comb
    casez %wide
      when 4'bzz01
        %zhit = 2'd1
      end
      default
        %zhit = 2'd0
      end
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let sub = sim.net("sized.sub").unwrap();
    let wide = sim.net("sized.wide").unwrap();
    let hit = sim.net("sized.hit").unwrap();
    let zhit = sim.net("sized.zhit").unwrap();
    // 8'd17 is 8'b0001_0001: a four-bit subject can never equal it.
    for v in 0..16u64 {
        sim.set(sub, Logic::from_u64(v, 4));
        assert_eq!(sim.get(hit).to_u64(), Some(0), "subject {v}");
    }
    // The item widens with zeros, so the subject's high nibble must be
    // zero as well; only the low bits are wildcards.
    sim.set(wide, Logic::from_u64(0x01, 8));
    assert_eq!(sim.get(zhit).to_u64(), Some(1));
    sim.set(wide, Logic::from_u64(0xf1, 8));
    assert_eq!(sim.get(zhit).to_u64(), Some(0));
}

/// The reset list reads a register before it forces it, so nothing it
/// computes may be shared with a driver that runs after the force. (The
/// list was a prologue before the settle when this was written; the
/// hazard is the same after it.)
#[test]
fn the_reset_list_does_not_share_its_reads() {
    let design = parse(
        "\
module shared
  net %clk u1 wire
  net %rst u1 wire
  net %a u8 reg
  net %b u8 reg
  net %sum u8 wire
  port clk in %clk
  port rst in %rst
  port a out %a
  port b out %b
  port sum out %sum
  assign %sum = add(%a, 8'd1)
  process p seq posedge %clk async posedge %rst
    if %rst
      %a <= 8'd0
      %b <= add(%a, 8'd1)
    else
      %a <= add(%a, 8'd1)
      %b <= 8'd7
    end
  end
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let rst = sim.net("shared.rst").unwrap();
    let a = sim.net("shared.a").unwrap();
    let sum = sim.net("shared.sum").unwrap();
    sim.set(rst, Logic::from_bool(false));
    sim.run_cycles(3);
    assert_eq!(sim.get(a).to_u64(), Some(3));
    assert_eq!(sim.get(sum).to_u64(), Some(4));
    // The reset clears `a` between edges, so `sum` is 1, not 4: the reset
    // list's own `add(a, 1)` must not be what the driver reuses.
    sim.set(rst, Logic::from_bool(true));
    assert_eq!(sim.get(a).to_u64(), Some(0));
    assert_eq!(sim.get(sum).to_u64(), Some(1));
}

/// A design that picks `picks` single bits out of a `width`-bit input
/// bus, spread over its whole width, into one output: the shape of a
/// read multiplexer built as an OR of columns of a flattened bus, which
/// is how `riscv_plic` builds its read data out of a 6 080-bit bus.
fn bit_picker(width: u32, picks: u32) -> String {
    let parts: Vec<String> = (0..picks)
        .rev()
        .map(|k| {
            let at = pick_at(width, picks, k);
            format!("%bus[{at}:{at}]")
        })
        .collect();
    format!(
        "\
module pick
  net %bus u{width} wire
  net %y u{picks} wire
  port bus in %bus
  port y out %y
  assign %y = {{{}}}
end
",
        parts.join(", ")
    )
}

/// The bus bit that [`bit_picker`]'s output bit `k` is.
fn pick_at(width: u32, picks: u32, k: u32) -> u64 {
    u64::from(k) * u64::from(width - 1) / u64::from(picks - 1)
}

/// Settles `rounds` new values of the bus through [`bit_picker`] and
/// returns how long that took, having checked every result.
fn time_bit_picker(width: u32, picks: u32, rounds: u64) -> std::time::Duration {
    let design = parse(&bit_picker(width, picks));
    let mut sim = check(&design, options()).unwrap().compile();
    let bus = sim.net("pick.bus").unwrap();
    let y = sim.net("pick.y").unwrap();
    let words = width.div_ceil(64) as usize;
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let start = std::time::Instant::now();
    for _ in 0..rounds {
        let mut value = vec![0u64; words];
        for w in &mut value {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *w = seed;
        }
        super::words::mask_top(&mut value, width);
        let want: u64 = (0..picks).fold(0, |acc, k| {
            let at = pick_at(width, picks, k);
            acc | ((value[(at / 64) as usize] >> (at % 64)) & 1) << k
        });
        sim.set(bus, Logic::from_planes(width, false, value, vec![0; words]));
        assert_eq!(sim.get(y).to_u64(), Some(want));
    }
    start.elapsed()
}

/// Taking a bit out of a wide value costs what is taken, not the width
/// of what it is taken from.
///
/// It compares two runs in this process and never a number of seconds:
/// the same 64 single-bit selects, out of a 128-bit bus and out of a
/// 6 144-bit one. Before this was fixed, every select copied its whole
/// source and shifted it, through two fresh allocations: measured on the
/// engine before the fix, the wide run took 8.8 times the narrow one
/// (50.0 ms against 5.7), and after it 1.4 times (2.8 ms against 2.0;
/// what remains is building and setting a 6 144-bit value each round). On the RV64 SoC the PLIC's read
/// multiplexer (64 columns of 95 bits picked out of its 6 080-bit bus)
/// did that 6 080 times whenever the bus changed, which was every clock
/// once a source was pending, and the simulation fell from 11 000 clocks
/// a second to 2 700.
///
/// What it would catch: an extract whose cost grows with its source's
/// width. What it would not: any other operation that does (an insert
/// still copies its whole base, which single assignment requires), or a
/// slowdown that is the same at both widths. The bound (4) is loose, so that
/// a loaded machine does not make it flaky, and the fastest of five
/// interleaved runs of each is what is compared.
#[test]
fn wide_selects_cost_what_they_select() {
    let (picks, rounds) = (64, 3_000);
    let mut narrow = std::time::Duration::MAX;
    let mut wide = std::time::Duration::MAX;
    for _ in 0..5 {
        narrow = narrow.min(time_bit_picker(128, picks, rounds));
        wide = wide.min(time_bit_picker(6_144, picks, rounds));
    }
    println!("64 one-bit selects: {narrow:?} from 128 bits, {wide:?} from 6 144");
    assert!(
        wide < narrow * 4,
        "64 one-bit selects from a 6 144-bit bus took {wide:?}, from a 128-bit one {narrow:?}"
    );
}

/// A function's inlined arguments and result are nets the calling process
/// assigns only in the branch that calls it and reads only there. They
/// hold their value elsewhere in the event simulator, which nothing can
/// see, so they are not latches; the same partial assignment of a net
/// another unit reads, or that nothing reads at all, still is.
#[test]
fn a_temporary_only_its_process_reads_is_not_a_latch() {
    let temp = |reader: &str| {
        format!(
            "\
module temp
  net %en u1 wire
  net %a u8 wire
  net %y u8 wire
  net %z u8 wire
  net %t u8 var
  port en in %en
  port a in %a
  port y out %y
  port z out %z
  {reader}
  process comb
    if %en
      %t = add(%a, 8'd1)
      %y = %t
    else
      %y = 8'd0
    end
  end
end
"
        )
    };
    let design = parse(&temp("assign %z = 8'd0"));
    let mut sim = check(&design, options()).unwrap().compile();
    let en = sim.net("temp.en").unwrap();
    let a = sim.net("temp.a").unwrap();
    let y = sim.net("temp.y").unwrap();
    sim.set(a, Logic::from_u64(4, 8));
    sim.set(en, Logic::from_bool(true));
    assert_eq!(sim.get(y).to_u64(), Some(5));
    sim.set(en, Logic::from_bool(false));
    assert_eq!(sim.get(y).to_u64(), Some(0));

    // Read by another unit, the held value is visible: a latch.
    let problems = refuse(&temp("assign %z = %t"));
    assert!(
        problems
            .iter()
            .any(|p| p.object == "temp.t" && p.reason == Reason::Latch)
    );
}

/// The Verilog elaborator writes `v[8 * i +: 8]` with a signed `i` as
/// `{v, 7'bx}[8 * i + 7 +: 8]`, padding the operand below with unknown
/// bits for a slice that reaches under it. Those bits are outside the
/// operand, which this engine reads as zero everywhere else, so the
/// padding is taken as zeros; an unknown bit anywhere else is still
/// refused.
#[test]
fn the_padding_of_an_indexed_slice_reads_as_zero() {
    let design = parse(
        "\
module pad
  net %v u16 wire
  net %off s32 wire
  net %y u8 wire
  port v in %v
  port off in %off
  port y out %y
  assign %y = {%v, 7'bxxxxxxx}[add(resize(%off, s33), 33'sd7) +: 8]
end
",
    );
    let mut sim = check(&design, options()).unwrap().compile();
    let v = sim.net("pad.v").unwrap();
    let off = sim.net("pad.off").unwrap();
    let y = sim.net("pad.y").unwrap();
    sim.set(v, Logic::from_u64(0xA5C3, 16));
    sim.set(off, Logic::from_u64(8, 32));
    assert_eq!(sim.get(y).to_u64(), Some(0xA5));
    sim.set(off, Logic::from_u64(0, 32));
    assert_eq!(sim.get(y).to_u64(), Some(0xC3));
    // Four bits below the operand: its low nibble on top of four zeros.
    sim.set(
        off,
        Logic::from_u64((-4i64).cast_unsigned() & 0xFFFF_FFFF, 32),
    );
    assert_eq!(sim.get(y).to_u64(), Some(0x30));

    let problems = refuse(
        "\
module notpad
  net %v u16 wire
  net %y u8 wire
  port v in %v
  port y out %y
  assign %y = {%v[3:0], 4'bxxxx}
end
",
    );
    assert!(
        problems
            .iter()
            .any(|p| matches!(p.reason, Reason::UnknownConstant(_)))
    );
}
