// snes_apu — the Super Nintendo's sound module.
//
// What it is
//   The `spc700` processor, 64 KiB of RAM, three timers, the four ports
//   the main processor talks through, the 64-byte boot ROM slot, and the
//   DSP, `sdsp`, behind its two registers at $F2 and $F3, whose echo
//   buffer is in the same RAM. docs/snes.md §3.5 is the
//   contract this is written to.
//
// Where it comes from
//   The SNESdev wiki's "S-SMP" page for the registers at $F0 to $FF,
//   read while this was written, and Fullsnes for what agrees with it.
//   The structure of a timer — a divider, an eight-bit stage that counts
//   to the target, a four-bit output — is **quoted from memory of**
//   Fullsnes and anomie's documents and was not re-read. No emulator's
//   source and no other core's was read. Nothing here is measured
//   against a part or a test ROM; `README.md` says what the tests hold
//   it to.
//
// Clocking
//   One clock, and **the processor's paths are multicycle paths**: every
//   register of `u_cpu` changes only at the end of a processor cycle,
//   which is every second `aclk_en`, and everything it reads — the RAM's
//   output, the boot ROM, the timers, and the ports, which are shown to
//   it as they stood one audio clock earlier — has been still for at
//   least one `aclk_en` interval by then. `README.md` has the constraint
//   a board gives its timer and the arithmetic behind it.
//
//   `aclk_en` is one pulse per 2.048 MHz and the processor takes a
//   cycle on every second one, 1.024 MHz. **It must not be high in two
//   clocks running**, and for the DSP it has to be a good deal slower
//   than that: see below.
//
//   The one RAM is shared. The processor writes it in the clock that
//   ends its cycle, and reads it in the clock of the `aclk_en` in the
//   middle of its cycle, the byte being kept for it from the clock
//   after. In every other clock the RAM is the DSP's: `sdsp` is held
//   (`stall`) in the two clocks of each processor cycle that are not.
//
//   **The DSP needs clocks.** It works a sample out in a few hundred
//   clocks — `ip/audio/sdsp/README.md` has the measured figure — and a
//   sample is 64 `aclk_en`. At the console's rate, some 2 700 clocks a
//   sample, that is nothing; with `aclk_en` every second clock, as most
//   of this module's tests run it, the DSP cannot keep up, `dsp_overrun`
//   goes high and the audio is wrong while everything else works.
//
// The memory map, as the processor sees it
//   $0000-$00EF  RAM
//   $00F0        TEST: not implemented. Writes do nothing, reads zero.
//   $00F1        CONTROL, write only: bit 7 maps the boot ROM, bits 5
//                and 4 clear the bytes the main processor sent to ports
//                2-3 and 0-1, bits 2-0 enable the timers. A timer whose
//                bit goes from 0 to 1 has its count and its output
//                cleared. Reads zero. Reset: ROM mapped, timers off.
//   $00F2        the DSP's register address, read and write
//   $00F3        the DSP's register at that address. Addresses $80 to
//                $FF read the same registers and are not written
//   $00F4-$00F7  the ports: a write is what the main processor reads at
//                $2140-$2143; a read is what the main processor wrote
//   $00F8-$00F9  RAM
//   $00FA-$00FC  timer targets, write only, reads zero. Zero means 256.
//   $00FD-$00FF  timer outputs: four bits, cleared by being read
//   $0100-$FFBF  RAM
//   $FFC0-$FFFF  the boot ROM while CONTROL bit 7 is set, RAM otherwise
//
//   **Every write also reaches the RAM underneath**, registers and boot
//   ROM included, so a program uploaded over the boot ROM's addresses is
//   there when the ROM is unmapped.
//
// Timers
//   Timers 0 and 1 tick every 128 processor cycles (8 kHz) and timer 2
//   every 16 (64 kHz), from dividers that run whether a timer is enabled
//   or not. On a tick an enabled timer's count goes up by one; when it
//   reaches the target it returns to zero and the four-bit output goes
//   up by one, wrapping at sixteen. Reading an output clears it; a tick
//   that lands in the cycle of the read is not lost, the output becomes
//   one. A wait cycle of the processor reads nothing and clears nothing
//   (`ip/cpu/spc700/README.md`).
//
// The boot ROM
//   IPL_FROM_FILE = 0 uses `snes_apu_ipl`, the loader written for this
//   repository (examples/snes/sw/ipl.s) — functionally compatible with
//   the documented upload handshake and **not** the original's bytes.
//   IPL_FROM_FILE = 1 loads IPL_FILE with $readmemh instead: 64 bytes,
//   offset 0 being $FFC0. That is for a user who owns a console and
//   supplies its ROM; none is in this repository.
//
// What it does not do
//   No TEST register: its wait states, its RAM write protect and
//   its timer halt are not built. A port written by both sides in the
//   same clock is simply two registers, each written by one side; the
//   part's behaviour when a read and a write of a port coincide (the
//   wiki says a read can be wrong) is not modelled. If the main
//   processor writes a port in the very clock CONTROL clears it, the
//   write wins — a choice, not a measurement.
module snes_apu #(
    // 0: the loader built in. 1: the file below.
    parameter IPL_FROM_FILE = 0,
    // 64 bytes for $readmemh, used only when IPL_FROM_FILE is 1.
    parameter IPL_FILE      = "ipl.hex",
    // 1: with the DSP. 0: without it — $F3 reads zero and the audio
    // output is silence at 32 kHz, the processor, the RAM, the timers
    // and the ports being exactly what they are with it.
    parameter DSP           = 1
) (
    input  wire        clk,
    input  wire        rst_n,
    // One pulse per 2.048 MHz; the processor runs on every second one.
    input  wire        aclk_en,

    // The four ports, $2140-$2143 on the main processor's bus B.
    input  wire [1:0]  port_addr,
    input  wire [7:0]  port_din,
    output wire [7:0]  port_dout,
    input  wire        port_rd,   // unused: a read changes nothing
    input  wire        port_wr,

    // Signed samples, one for every 32 processor cycles: 32 kHz.
    output wire        audio_valid,
    output wire [15:0] audio_l,
    output wire [15:0] audio_r,
    // High, and it stays high, once the DSP has been asked for a sample
    // before it finished the one before: `aclk_en` is too fast for it.
    output wire        dsp_overrun
);
    // -----------------------------------------------------------------
    // The processor, on every second audio clock.
    // -----------------------------------------------------------------
    reg  phase;
    wire cpu_ce = aclk_en & phase;
    // The audio clock in the middle of a processor cycle: when the
    // processor's read of the RAM and of the DSP is made.
    wire cpu_mid = aclk_en & ~phase;

    wire [15:0] cpu_addr;
    wire [7:0]  cpu_dout;
    reg  [7:0]  cpu_din;
    wire        cpu_rd;
    wire        cpu_we;
    wire        cpu_sync;
    wire        cpu_sleeping;
    wire        cpu_stopped;

    spc700 u_cpu (
        .clk(clk), .rst_n(rst_n), .ce(cpu_ce),
        .addr(cpu_addr), .dout(cpu_dout), .din(cpu_din),
        .rd(cpu_rd), .we(cpu_we), .sync(cpu_sync),
        .sleeping(cpu_sleeping), .stopped(cpu_stopped),
        // Save-state not yet brought out of the sound unit: hold it off.
        .ss_o(), .ss_i(97'd0), .ss_we(1'b0)
    );

    // The processor's address, data and strobes are functions of its
    // state and change only at `cpu_ce`. What decodes them into the
    // registers below does so through a copy loaded every clock, which
    // is the same thing by the next `cpu_ce` — two clocks later at the
    // very least — and starts at a register. The RAM's address and the
    // DSP's read at `cpu_mid`, which may be the very next clock, use the
    // processor's own.
    reg [15:0] q_addr;
    reg [7:0]  q_dout;
    reg        q_rd, q_we;
    always @(posedge clk) begin
        q_addr <= cpu_addr;
        q_dout <= cpu_dout;
        q_rd   <= cpu_rd;
        q_we   <= cpu_we;
    end

    wire rd_now = cpu_ce & q_rd;   // a read ends at this edge
    wire wr_now = cpu_ce & q_we;   // a write lands at this edge

    wire io_page = (q_addr[15:4] == 12'h00F);
    wire [3:0] io_reg = q_addr[3:0];
    wire in_ipl = (q_addr[15:6] == 10'h3FF);

    // -----------------------------------------------------------------
    // 64 KiB of RAM. Every write lands here whatever else it does.
    // -----------------------------------------------------------------
    wire [15:0] dsp_mem_addr;
    wire        dsp_mem_rd;
    wire        dsp_mem_wr;    // the echo; never in the processor's clocks
    wire [7:0]  dsp_mem_wdata;
    wire        dsp_mem = dsp_mem_rd | dsp_mem_wr;
    wire [15:0] ram_addr  = dsp_mem ? dsp_mem_addr : cpu_addr;
    wire        ram_we    = wr_now | dsp_mem_wr;
    wire [7:0]  ram_wdata = dsp_mem_wr ? dsp_mem_wdata : q_dout;

    reg [7:0] ram [0:65535];
    reg [7:0] ram_q;
    always @(posedge clk) begin
        if (ram_we) ram[ram_addr] <= ram_wdata;
        ram_q <= ram[ram_addr];
    end

    // The processor's byte: read at `cpu_mid`, out of the RAM the clock
    // after, and kept here while the DSP uses the RAM.
    reg       mid_q;
    reg [7:0] cpu_ram_q;
    always @(posedge clk) begin
        mid_q <= cpu_mid;
        if (mid_q) cpu_ram_q <= ram_q;
    end

    // -----------------------------------------------------------------
    // The boot ROM slot.
    // -----------------------------------------------------------------
    wire [7:0] ipl_q;
    generate
        if (IPL_FROM_FILE != 0) begin : g_ipl_file
            reg [7:0] ipl [0:63];
            initial $readmemh(IPL_FILE, ipl);
            assign ipl_q = ipl[cpu_addr[5:0]];
        end else begin : g_ipl_builtin
            snes_apu_ipl u_ipl (.addr(cpu_addr[5:0]), .data(ipl_q));
        end
    endgenerate

    // -----------------------------------------------------------------
    // CONTROL, the DSP address, the ports.
    // -----------------------------------------------------------------
    reg        rom_en;
    reg [2:0]  timer_en;
    reg [7:0]  dsp_addr;
    wire [7:0] dsp_rdata;
    reg [31:0] from_cpu;   // what the main processor wrote, port 0 lowest
    reg [31:0] from_cpu_q; // and what the sound processor sees of it
    reg [31:0] to_cpu;     // what the sound processor wrote

    assign port_dout = to_cpu[{port_addr, 3'b000} +: 8];

    wire ctl_wr = wr_now & io_page & (io_reg == 4'h1);
    // A timer's enable bit going from 0 to 1.
    wire [2:0] timer_start = {3{ctl_wr}} & q_dout[2:0] & ~timer_en;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            phase    <= 1'b0;
            rom_en   <= 1'b1;
            timer_en <= 3'b000;
            dsp_addr <= 8'h00;
            from_cpu   <= 32'h00000000;
            from_cpu_q <= 32'h00000000;
            to_cpu     <= 32'h00000000;
        end else begin
            if (aclk_en) phase <= ~phase;
            // The main processor writes when it likes; the sound
            // processor is shown the bytes as they stood at the audio
            // clock *between* two of its cycles, so that nothing it
            // reads changes in the clock before it reads it.
            if (aclk_en & ~phase) from_cpu_q <= from_cpu;

            if (ctl_wr) begin
                rom_en   <= q_dout[7];
                timer_en <= q_dout[2:0];
                if (q_dout[4]) begin
                    from_cpu[15:0]   <= 16'h0000;
                    from_cpu_q[15:0] <= 16'h0000;
                end
                if (q_dout[5]) begin
                    from_cpu[31:16]   <= 16'h0000;
                    from_cpu_q[31:16] <= 16'h0000;
                end
            end
            if (wr_now & io_page & (io_reg == 4'h2)) dsp_addr <= q_dout;
            if (wr_now & io_page & (io_reg[3:2] == 2'b01))
                to_cpu[{io_reg[1:0], 3'b000} +: 8] <= q_dout;

            // After the clears above, so that it wins.
            if (port_wr) from_cpu[{port_addr, 3'b000} +: 8] <= port_din;
        end
    end

    // -----------------------------------------------------------------
    // The timers.
    // -----------------------------------------------------------------
    reg [6:0] div8k;    // 128 processor cycles to a tick
    reg [3:0] div64k;   // 16
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            div8k  <= 7'd0;
            div64k <= 4'd0;
        end else if (cpu_ce) begin
            div8k  <= div8k + 7'd1;
            div64k <= div64k + 4'd1;
        end
    end
    wire tick8k  = cpu_ce & (div8k == 7'd127);
    wire tick64k = cpu_ce & (div64k == 4'd15);

    wire io_wr = wr_now & io_page;
    wire io_rd = rd_now & io_page;
    wire [3:0] t0_out;
    wire [3:0] t1_out;
    wire [3:0] t2_out;

    snes_apu_timer u_t0 (
        .clk(clk), .rst_n(rst_n),
        .tick(tick8k & timer_en[0]), .start(timer_start[0]),
        .target_wr(io_wr & (io_reg == 4'hA)), .target(q_dout),
        .out_rd(io_rd & (io_reg == 4'hD)), .out(t0_out)
    );
    snes_apu_timer u_t1 (
        .clk(clk), .rst_n(rst_n),
        .tick(tick8k & timer_en[1]), .start(timer_start[1]),
        .target_wr(io_wr & (io_reg == 4'hB)), .target(q_dout),
        .out_rd(io_rd & (io_reg == 4'hE)), .out(t1_out)
    );
    snes_apu_timer u_t2 (
        .clk(clk), .rst_n(rst_n),
        .tick(tick64k & timer_en[2]), .start(timer_start[2]),
        .target_wr(io_wr & (io_reg == 4'hC)), .target(q_dout),
        .out_rd(io_rd & (io_reg == 4'hF)), .out(t2_out)
    );

    // -----------------------------------------------------------------
    // What the processor reads.
    // -----------------------------------------------------------------
    always @* begin
        cpu_din = cpu_ram_q;
        if (io_page) begin
            case (io_reg)
                4'h0, 4'h1: cpu_din = 8'h00;
                4'h2: cpu_din = dsp_addr;
                4'h3: cpu_din = dsp_rdata;
                4'h4, 4'h5, 4'h6, 4'h7: cpu_din = from_cpu_q[{io_reg[1:0], 3'b000} +: 8];
                4'hA, 4'hB, 4'hC: cpu_din = 8'h00;
                4'hD: cpu_din = {4'h0, t0_out};
                4'hE: cpu_din = {4'h0, t1_out};
                4'hF: cpu_din = {4'h0, t2_out};
                default: ;   // $F8, $F9: RAM
            endcase
        end else if (in_ipl & rom_en) begin
            cpu_din = ipl_q;
        end
    end

    // -----------------------------------------------------------------
    // The DSP: one sample every 32 processor cycles.
    // -----------------------------------------------------------------
    reg [4:0] sample_div;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) sample_div <= 5'd0;
        else if (cpu_ce) sample_div <= sample_div + 5'd1;
    end
    wire dsp_tick = cpu_ce & (sample_div == 5'd31);

    wire dsp_sel = io_page & (io_reg == 4'h3);

    generate
        if (DSP != 0) begin : g_dsp
            wire dsp_busy;
            sdsp u_dsp (
                .clk(clk), .rst_n(rst_n),
                .tick(dsp_tick), .stall(aclk_en),
                .mem_addr(dsp_mem_addr), .mem_rd(dsp_mem_rd),
                .mem_wr(dsp_mem_wr), .mem_wdata(dsp_mem_wdata), .mem_rdata(ram_q),
                .reg_addr(dsp_addr[6:0]), .reg_wdata(q_dout),
                .reg_wr(wr_now & dsp_sel & ~dsp_addr[7]),
                // The register `dsp_addr` names is read in the middle of
                // *every* processor cycle, and not only of one that
                // reads $F3: `reg_rdata` is looked at by no other, the
                // DSP is held in that clock in any case (`stall`), and
                // the processor's address — a long way from its state —
                // then has no part in the DSP's register address.
                .reg_rd(cpu_mid),
                .reg_rdata(dsp_rdata),
                .audio_valid(audio_valid), .audio_l(audio_l), .audio_r(audio_r),
                .busy(dsp_busy), .overrun(dsp_overrun),
                // Save-state not yet brought out of the sound unit: off.
                .ss_o(), .ss_i(2299'd0), .ss_we(1'b0),
                .ss_reg_addr(7'd0), .ss_reg_we(1'b0), .ss_reg_din(8'd0),
                .ss_reg_dout()
            );
        end else begin : g_no_dsp
            assign dsp_mem_addr = 16'h0000;
            assign dsp_mem_rd   = 1'b0;
            assign dsp_mem_wr   = 1'b0;
            assign dsp_mem_wdata = 8'h00;
            assign dsp_rdata    = 8'h00;
            assign audio_valid  = dsp_tick;
            assign audio_l      = 16'h0000;
            assign audio_r      = 16'h0000;
            assign dsp_overrun  = 1'b0;
        end
    endgenerate
endmodule

// One timer: an eight-bit count that returns to zero at the target, and a
// four-bit output that counts the returns and is cleared by being read.
module snes_apu_timer (
    input  wire       clk,
    input  wire       rst_n,
    input  wire       tick,       // the divider's tick, if enabled
    input  wire       start,      // the enable bit went from 0 to 1
    input  wire       target_wr,
    input  wire [7:0] target,
    input  wire       out_rd,     // the output is being read
    output reg  [3:0] out
);
    reg  [7:0] goal;
    reg  [7:0] count;
    // Zero stands for 256, which eight bits of count reach by wrapping.
    wire [7:0] next = count + 8'd1;
    wire       hit  = tick & (next == goal);

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            goal  <= 8'h00;
            count <= 8'h00;
            out   <= 4'h0;
        end else begin
            if (target_wr) goal <= target;
            if (start) begin
                count <= 8'h00;
                out   <= 4'h0;
            end else begin
                if (tick) count <= hit ? 8'h00 : next;
                // Reading clears, and a hit in the same cycle is the
                // first of the next count.
                if (out_rd) out <= hit ? 4'h1 : 4'h0;
                else if (hit) out <= out + 4'h1;
            end
        end
    end
endmodule
