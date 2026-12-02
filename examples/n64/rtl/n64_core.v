// n64_core — a Nintendo 64 compatible console, as far as it is built,
// without its SDRAM controller: the processor, RDRAM's arbiter, the MI,
// PI and RI, a cartridge whose ROM image lives in the SDRAM, and a boot
// stub.
//
// What it does
//   `n64_console` is this and `sdram_burst`, wired; a board whose SDRAM
//   controller comes with its pins (`sdram_burst_xc7`) instantiates
//   this and that instead. It has no vendor primitive and one clock.
//   README.md has the map, the clocks and what a board has to supply;
//   docs/n64.md is the plan this is step 3 of.
//
//   One clock. Everything here runs on `clk`, 62.5 MHz: the rate of
//   the console's RCP, which is also a rate the multi-cycle `vr4300`
//   closes on the part this is for, and one `sdram_burst` runs the
//   SDRAM at with CAS latency 2. The processor's Count is kept honest
//   whatever `clk` is: `count_tick` is pulsed COUNT_NUM times in every
//   COUNT_DEN cycles, 3 in 4 of 62.5 MHz being the 46.875 MHz the
//   part's Count advances at.
//
//   The map, decoded from the processor's bus (docs/n64.md §1):
//
//     0000_0000-03EF_FFFF  RDRAM, through `n64_rdram_cpu`
//     03F0_0000-03FF_FFFF  RDRAM's own registers: answered, read zero
//     0430_0000            `n64_mi`
//     0460_0000            `n64_pi`
//     0470_0000            the RI registers, in `n64_rdram`
//     0500_0000-1FBF_FFFF  the cartridge bus, through `n64_pi`
//     1FC0_0000-1FC0_07FF  `n64_boot`: the stub, then PIF RAM's stand-in
//     1FD0_0000-7FFF_FFFF  the cartridge bus again
//
//   Anything else is never answered and the processor waits for ever,
//   which is what the console does with an address its RCP does not
//   decode — and also, for now, with the blocks that are not built:
//   the RSP, the RDP, the VI, the AI and the SI.
//
//   The SDRAM side is three client ports of `sdram_burst`, packed as
//   that controller packs them: port 0 is RDRAM (`n64_rdram`, which
//   arbitrates the console's own clients first), port 1 the
//   cartridge's ROM, and port 2 the loader `ld_*`, through which a
//   board writes a ROM image a word at a time while `run` is low.
//   `run` low holds the processor and the RCP in reset and leaves the
//   loader working.
//
//   Text. A program writes to the IS-Viewer device on the cartridge
//   bus and the bytes come out of `text_*`; a board puts a UART behind
//   it, a testbench reads it.
//
// What it does not do
//   Video, audio and controllers. The ports are here so that a board
//   top does not change when they arrive, and they are tied off:
//   `vid_*` and `aud_*` are zero and `pad_*` is not read. See
//   README.md, "What is not built".
module n64_core #(
    parameter BOOT_FILE        = "sw/boot.hex",
    // 1: 8 MiB of RDRAM. 0: 4 MiB.
    parameter EXPANSION        = 1,
    // Count advances COUNT_NUM times in COUNT_DEN cycles of `clk`.
    parameter COUNT_NUM        = 3,
    parameter COUNT_DEN        = 4
) (
    input  wire        clk,
    input  wire        rst_n,
    // Low: the processor and the RCP are held in reset.
    input  wire        run,

    // What a console's PIF knows: 0 PAL, 1 NTSC, 2 MPAL; and the seed
    // of the cartridge's CIC (3F for a 6102).
    input  wire [1:0]  tv_type,
    input  wire [7:0]  cic_seed,

    // Three client ports of sdram_burst: RDRAM, the ROM, the loader.
    output wire [2:0]  s_cmd_valid,
    input  wire [2:0]  s_cmd_ready,
    output wire [2:0]  s_cmd_we,
    output wire [71:0] s_cmd_addr,
    output wire [11:0] s_cmd_len,
    output wire [2:0]  s_wr_valid,
    input  wire [2:0]  s_wr_ready,
    output wire [47:0] s_wr_data,
    output wire [5:0]  s_wr_be,
    input  wire [2:0]  s_rd_valid,
    input  wire [47:0] s_rd_data,
    input  wire [2:0]  s_rd_last,

    // The loader: one SDRAM word per handshake, `ld_valid` held until
    // `ld_ready`. The address is the SDRAM's own.
    input  wire        ld_valid,
    output wire        ld_ready,
    input  wire [23:0] ld_addr,
    input  wire [15:0] ld_data,

    // IS-Viewer's text.
    output wire        text_valid,
    output wire [7:0]  text_data,
    input  wire        text_ready,

    // The picture: not built, zero.
    output wire        vid_valid,
    output wire        vid_hsync,
    output wire        vid_vsync,
    output wire [7:0]  vid_r,
    output wire [7:0]  vid_g,
    output wire [7:0]  vid_b,

    // The sound: not built, zero.
    output wire        aud_valid,
    output wire [15:0] aud_l,
    output wire [15:0] aud_r,

    // One controller: not built, not read.
    input  wire        pad_present,
    input  wire [15:0] pad_buttons,
    input  wire [7:0]  pad_x,
    input  wire [7:0]  pad_y
);
    // ------------------------------------------------------------------
    // Reset and time
    // ------------------------------------------------------------------
    // The reset of everything but the loader: a register, low while
    // `rst_n` is or `run` is not.
    reg core_rst_n;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) core_rst_n <= 1'b0;
        else        core_rst_n <= run;
    end

    // The accumulator holds less than COUNT_DEN; the sum may reach
    // COUNT_DEN + COUNT_NUM - 1.
    localparam AW = $clog2(COUNT_DEN);
    localparam CW = $clog2(COUNT_DEN + COUNT_NUM);
    reg  [AW-1:0] count_acc;
    wire [CW-1:0] count_sum  = {{(CW-AW){1'b0}}, count_acc} + COUNT_NUM[CW-1:0];
    wire          count_tick = (count_sum >= COUNT_DEN[CW-1:0]);
    wire [CW-1:0] count_wrap = count_sum - COUNT_DEN[CW-1:0];
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) count_acc <= {AW{1'b0}};
        else        count_acc <= count_tick ? count_wrap[AW-1:0] : count_sum[AW-1:0];
    end

    // ------------------------------------------------------------------
    // The processor
    // ------------------------------------------------------------------
    wire [31:0] bus_addr;
    wire        bus_req;
    wire        bus_we;
    wire        bus_fetch;
    wire [3:0]  bus_be;
    wire [31:0] bus_wdata;
    wire        bus_ready;
    wire [31:0] bus_rdata;
    wire        cpu_irq;
    wire        dbg_step;
    wire        dbg_trap;
    wire [63:0] dbg_pc;
    wire [4:0]  dbg_reg;
    wire [63:0] dbg_data;

    vr4300 #(.COUNT_ON_STEP(0)) cpu (
        .clk(clk), .rst_n(core_rst_n),
        .bus_addr(bus_addr), .bus_req(bus_req), .bus_we(bus_we),
        .bus_fetch(bus_fetch), .bus_be(bus_be), .bus_wdata(bus_wdata),
        .bus_ready(bus_ready), .bus_rdata(bus_rdata),
        // Int0 is the RCP's. Int1 is the cartridge's and Int2 the reset
        // button's warning; nothing drives them here.
        .irq({4'd0, cpu_irq}), .nmi(1'b0), .count_tick(count_tick),
        .dbg_step(dbg_step), .dbg_trap(dbg_trap), .dbg_pc(dbg_pc),
        .dbg_reg(dbg_reg), .dbg_data(dbg_data)
    );

    // ------------------------------------------------------------------
    // The map
    // ------------------------------------------------------------------
    wire sel_ram  = (bus_addr[31:26] == 6'd0) && (bus_addr[25:20] != 6'h3F);
    wire sel_rreg = (bus_addr[31:20] == 12'h03F);
    wire sel_mi   = (bus_addr[31:20] == 12'h043);
    wire sel_pi   = (bus_addr[31:20] == 12'h046);
    wire sel_ri   = (bus_addr[31:20] == 12'h047);
    wire sel_boot = (bus_addr[31:11] == 21'h03F800);
    wire sel_cart = !bus_addr[31] &&
                    ((bus_addr >= 32'h0500_0000 && bus_addr < 32'h1FC0_0000) ||
                     (bus_addr >= 32'h1FD0_0000));

    wire        ram_ready,  mi_ready,  pi_ready,  ri_ready,  boot_ready, io_ready;
    wire [31:0] ram_rdata,  mi_rdata,  pi_rdata,  ri_rdata,  boot_rdata, io_rdata;

    // RDRAM's own registers: there is no Rambus device to have them.
    reg rreg_ack;
    always @(posedge clk or negedge core_rst_n) begin
        if (!core_rst_n) rreg_ack <= 1'b0;
        else             rreg_ack <= bus_req && sel_rreg && !rreg_ack;
    end

    // The answer is chosen by who answers, not by the address. Each
    // block's ready is a register that rises only for a request it was
    // selected for, for one cycle, while the processor holds the
    // address; so at most one is high, and the address decode above is
    // on the way into the blocks and not on the way back into the
    // processor, whose own paths from here are long enough.
    assign bus_ready = ram_ready | rreg_ack | mi_ready | pi_ready |
                       ri_ready  | boot_ready | io_ready;
    assign bus_rdata = ({32{ram_ready}}  & ram_rdata)
                     | ({32{mi_ready}}   & mi_rdata)
                     | ({32{pi_ready}}   & pi_rdata)
                     | ({32{ri_ready}}   & ri_rdata)
                     | ({32{boot_ready}} & boot_rdata)
                     | ({32{io_ready}}   & io_rdata);

    // ------------------------------------------------------------------
    // RDRAM and its clients, in docs/n64.md §3.3's order of priority:
    // VI, AI, RDP, RSP, PI, SI, the processor. Only PI and the
    // processor exist; the others are tied off.
    // ------------------------------------------------------------------
    localparam NP = 7;
    localparam P_PI = 4, P_CPU = 6;

    wire [NP-1:0]    r_cmd_valid, r_cmd_ready, r_cmd_we;
    wire [NP*22-1:0] r_cmd_addr;
    wire [NP*4-1:0]  r_cmd_len;
    wire [NP-1:0]    r_wr_valid, r_wr_ready;
    wire [NP*18-1:0] r_wr_data;
    wire [NP*2-1:0]  r_wr_be;
    wire [NP-1:0]    r_rd_valid, r_rd_last;
    wire [NP*18-1:0] r_rd_data;

    wire        c_cmd_valid, c_cmd_we, c_wr_valid;
    wire [21:0] c_cmd_addr;
    wire [3:0]  c_cmd_len;
    wire [17:0] c_wr_data;
    wire [1:0]  c_wr_be;
    wire        p_cmd_valid, p_cmd_we, p_wr_valid;
    wire [21:0] p_cmd_addr;
    wire [3:0]  p_cmd_len;
    wire [17:0] p_wr_data;
    wire [1:0]  p_wr_be;

    assign r_cmd_valid = {c_cmd_valid, 1'b0, p_cmd_valid, 4'd0};
    assign r_cmd_we    = {c_cmd_we,    1'b0, p_cmd_we,    4'd0};
    assign r_cmd_addr  = {c_cmd_addr, 22'd0, p_cmd_addr, 88'd0};
    assign r_cmd_len   = {c_cmd_len,   4'd0, p_cmd_len,  16'd0};
    assign r_wr_valid  = {c_wr_valid,  1'b0, p_wr_valid,  4'd0};
    assign r_wr_data   = {c_wr_data,  18'd0, p_wr_data,  72'd0};
    assign r_wr_be     = {c_wr_be,     2'd0, p_wr_be,     8'd0};

    wire        over_range;
    wire        m_cmd_valid, m_cmd_ready, m_cmd_we;
    wire [23:0] m_cmd_addr;
    wire [3:0]  m_cmd_len;
    wire        m_wr_valid, m_wr_ready;
    wire [15:0] m_wr_data;
    wire [1:0]  m_wr_be;
    wire        m_rd_valid, m_rd_last;
    wire [15:0] m_rd_data;

    n64_rdram #(.NPORTS(NP), .EXPANSION(EXPANSION)) rdram (
        .clk(clk), .rst_n(core_rst_n),
        .cmd_valid(r_cmd_valid), .cmd_ready(r_cmd_ready), .cmd_we(r_cmd_we),
        .cmd_addr(r_cmd_addr), .cmd_len(r_cmd_len),
        .wr_valid(r_wr_valid), .wr_ready(r_wr_ready),
        .wr_data(r_wr_data), .wr_be(r_wr_be),
        .rd_valid(r_rd_valid), .rd_data(r_rd_data), .rd_last(r_rd_last),
        .m_cmd_valid(m_cmd_valid), .m_cmd_ready(m_cmd_ready), .m_cmd_we(m_cmd_we),
        .m_cmd_addr(m_cmd_addr), .m_cmd_len(m_cmd_len),
        .m_wr_valid(m_wr_valid), .m_wr_ready(m_wr_ready),
        .m_wr_data(m_wr_data), .m_wr_be(m_wr_be),
        .m_rd_valid(m_rd_valid), .m_rd_data(m_rd_data), .m_rd_last(m_rd_last),
        .reg_req(bus_req && sel_ri), .reg_we(bus_we), .reg_addr(bus_addr[19:2]),
        .reg_wdata(bus_wdata), .reg_ready(ri_ready), .reg_rdata(ri_rdata),
        .over_range(over_range)
    );

    n64_rdram_cpu ram (
        .clk(clk), .rst_n(core_rst_n),
        .req(bus_req && sel_ram), .we(bus_we), .addr(bus_addr[25:2]),
        .be(bus_be), .wdata(bus_wdata), .ready(ram_ready), .rdata(ram_rdata),
        .over(over_range),
        .cmd_valid(c_cmd_valid), .cmd_ready(r_cmd_ready[P_CPU]), .cmd_we(c_cmd_we),
        .cmd_addr(c_cmd_addr), .cmd_len(c_cmd_len),
        .wr_valid(c_wr_valid), .wr_ready(r_wr_ready[P_CPU]),
        .wr_data(c_wr_data), .wr_be(c_wr_be),
        .rd_valid(r_rd_valid[P_CPU]), .rd_data(r_rd_data[P_CPU * 18 +: 18]),
        .rd_last(r_rd_last[P_CPU])
    );

    // ------------------------------------------------------------------
    // MI
    // ------------------------------------------------------------------
    wire pi_irq;
    wire dp_clear;

    n64_mi mi (
        .clk(clk), .rst_n(core_rst_n),
        .reg_req(bus_req && sel_mi), .reg_we(bus_we), .reg_addr(bus_addr[19:2]),
        .reg_wdata(bus_wdata), .reg_ready(mi_ready), .reg_rdata(mi_rdata),
        // SP, SI, AI, VI, PI, DP.
        .irq_in({1'b0, pi_irq, 4'd0}), .cpu_irq(cpu_irq), .dp_clear(dp_clear)
    );

    // ------------------------------------------------------------------
    // PI and the cartridge
    // ------------------------------------------------------------------
    wire        cart_req, cart_we, cart_ready, cart_none;
    wire [31:1] cart_addr;
    wire [15:0] cart_wdata, cart_rdata;

    n64_pi pi (
        .clk(clk), .rst_n(core_rst_n),
        .reg_req(bus_req && sel_pi), .reg_we(bus_we), .reg_addr(bus_addr[19:2]),
        .reg_wdata(bus_wdata), .reg_ready(pi_ready), .reg_rdata(pi_rdata),
        .irq(pi_irq),
        .io_req(bus_req && sel_cart), .io_we(bus_we), .io_addr(bus_addr[31:2]),
        .io_wdata(bus_wdata), .io_ready(io_ready), .io_rdata(io_rdata),
        .cmd_valid(p_cmd_valid), .cmd_ready(r_cmd_ready[P_PI]), .cmd_we(p_cmd_we),
        .cmd_addr(p_cmd_addr), .cmd_len(p_cmd_len),
        .wr_valid(p_wr_valid), .wr_ready(r_wr_ready[P_PI]),
        .wr_data(p_wr_data), .wr_be(p_wr_be),
        .rd_valid(r_rd_valid[P_PI]), .rd_data(r_rd_data[P_PI * 18 +: 18]),
        .rd_last(r_rd_last[P_PI]),
        .cart_req(cart_req), .cart_we(cart_we), .cart_addr(cart_addr),
        .cart_wdata(cart_wdata), .cart_ready(cart_ready), .cart_none(cart_none),
        .cart_rdata(cart_rdata)
    );

    wire        k_cmd_valid, k_cmd_ready, k_rd_valid;
    wire [23:0] k_cmd_addr;
    wire [15:0] k_rd_data;

    n64_cart cart (
        .clk(clk), .rst_n(core_rst_n),
        .cart_req(cart_req), .cart_we(cart_we), .cart_addr(cart_addr),
        .cart_wdata(cart_wdata), .cart_ready(cart_ready), .cart_none(cart_none),
        .cart_rdata(cart_rdata),
        .s_cmd_valid(k_cmd_valid), .s_cmd_ready(k_cmd_ready),
        .s_cmd_addr(k_cmd_addr), .s_rd_valid(k_rd_valid), .s_rd_data(k_rd_data),
        .text_valid(text_valid), .text_data(text_data), .text_ready(text_ready)
    );

    // ------------------------------------------------------------------
    // The boot stub
    // ------------------------------------------------------------------
    n64_boot #(.BOOT_FILE(BOOT_FILE)) boot (
        .clk(clk), .rst_n(core_rst_n),
        .req(bus_req && sel_boot), .we(bus_we), .addr(bus_addr[10:2]),
        .wdata(bus_wdata), .ready(boot_ready), .rdata(boot_rdata),
        .tv_type(tv_type), .cic_seed(cic_seed)
    );

    // ------------------------------------------------------------------
    // The loader: one word, one write.
    // ------------------------------------------------------------------
    reg [1:0] ld_state;        // 0 idle, 1 command, 2 data, 3 done
    wire      l_cmd_ready, l_wr_ready;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            ld_state <= 2'd0;
        end else begin
            case (ld_state)
                2'd0: if (ld_valid)    ld_state <= 2'd1;
                2'd1: if (l_cmd_ready) ld_state <= 2'd2;
                2'd2: if (l_wr_ready)  ld_state <= 2'd3;
                default:               ld_state <= 2'd0;
            endcase
        end
    end
    assign ld_ready = (ld_state == 2'd3);

    // ------------------------------------------------------------------
    // The SDRAM's three ports.
    // ------------------------------------------------------------------
    assign m_cmd_ready = s_cmd_ready[0];
    assign m_wr_ready  = s_wr_ready[0];
    assign m_rd_valid  = s_rd_valid[0];
    assign m_rd_data   = s_rd_data[15:0];
    assign m_rd_last   = s_rd_last[0];
    assign k_cmd_ready = s_cmd_ready[1];
    assign k_rd_valid  = s_rd_valid[1];
    assign k_rd_data   = s_rd_data[31:16];
    assign l_cmd_ready = s_cmd_ready[2];
    assign l_wr_ready  = s_wr_ready[2];

    assign s_cmd_valid = {ld_state == 2'd1, k_cmd_valid, m_cmd_valid};
    assign s_cmd_we    = {1'b1, 1'b0, m_cmd_we};
    assign s_cmd_addr  = {ld_addr, k_cmd_addr, m_cmd_addr};
    assign s_cmd_len   = {4'd0, 4'd0, m_cmd_len};
    assign s_wr_valid  = {ld_state == 2'd2, 1'b0, m_wr_valid};
    assign s_wr_data   = {ld_data, 16'd0, m_wr_data};
    assign s_wr_be     = {2'b11, 2'b00, m_wr_be};

    // ------------------------------------------------------------------
    // Not built
    // ------------------------------------------------------------------
    assign vid_valid = 1'b0;
    assign vid_hsync = 1'b0;
    assign vid_vsync = 1'b0;
    assign vid_r     = 8'd0;
    assign vid_g     = 8'd0;
    assign vid_b     = 8'd0;
    assign aud_valid = 1'b0;
    assign aud_l     = 16'd0;
    assign aud_r     = 16'd0;
endmodule
