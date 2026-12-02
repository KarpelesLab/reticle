// snes_rom_sdram_tb — the console's ROM adapter on `sdram_burst`, as a
// board wires the two, for tests/ip_sdram_burst.rs.
//
// The controller has two client ports here. **Port 0 is the console's**:
// `snes_rom_sdram`, reading a byte at a time, and it has the priority.
// **Port 1 is the board's**: whatever writes the cartridge image into
// the memory while the console's `hold` is high. It is brought out under
// the controller's own port names, so that the bench that drives
// `sdram_burst` alone drives this unchanged and plays the board.
//
// That is the answer to "who owns the controller while an image is
// loaded": nobody has to. The loader has a port of its own and the
// controller arbitrates; while `hold` is high the console asks for
// nothing, and once it runs the loader asks for nothing.
module snes_rom_sdram_tb #(
    // Unused: the bench passes the number of ports it drives itself.
    parameter NPORTS      = 1,
    parameter CLK_MHZ     = 166,
    parameter CAS_LATENCY = 3,
    parameter T_INIT_US   = 200,
    parameter CAL_EN      = 0,
    // Unused: the console's port has the priority here.
    parameter PRIO        = 0,
    // How long the console may hold a refresh off, in controller cycles.
    parameter REF_HOLD_MAX = 600
) (
    input  wire        clk,
    input  wire        rst_n,

    // The console's ROM port.
    input  wire [21:0] rom_addr,
    input  wire        rom_rd,
    output wire [7:0]  rom_data,
    output wire        rom_ready,
    input  wire        rom_quiet,

    // The board's port: controller port 1.
    input  wire        cmd_valid,
    output wire        cmd_ready,
    input  wire        cmd_we,
    input  wire [23:0] cmd_addr,
    input  wire [3:0]  cmd_len,
    input  wire        wr_valid,
    output wire        wr_ready,
    input  wire [15:0] wr_data,
    input  wire [1:0]  wr_be,
    output wire        rd_valid,
    output wire [15:0] rd_data,
    output wire        rd_last,

    output wire        init_done,
    input  wire        cal_req,
    output wire        cal_busy,
    output wire        cal_ok,
    output wire [4:0]  cal_tap,
    output wire        cal_edge,
    output wire [1:0]  cal_lat,

    output wire        sdram_cke,
    output wire        sdram_cs_n,
    output wire        sdram_ras_n,
    output wire        sdram_cas_n,
    output wire        sdram_we_n,
    output wire [1:0]  sdram_ba,
    output wire [12:0] sdram_a,
    output wire [1:0]  sdram_dqm,
    output wire [15:0] sdram_dq_o,
    output wire        sdram_dq_oe,
    input  wire [15:0] dq_rise,
    input  wire [15:0] dq_fall,
    output wire [4:0]  dly_tap,
    output wire        dly_ld
);
    wire        r_cmd_valid, r_cmd_we;
    wire [23:0] r_cmd_addr;
    wire [3:0]  r_cmd_len;
    wire [1:0]  c_cmd_ready, c_wr_ready, c_rd_valid, c_rd_last;
    wire [31:0] c_rd_data;
    wire        ref_hold;

    snes_rom_sdram u_rom (
        .clk       (clk),
        .rst_n     (rst_n),
        .rom_addr  (rom_addr),
        .rom_rd    (rom_rd),
        .rom_data  (rom_data),
        .rom_ready (rom_ready),
        .rom_quiet (rom_quiet),
        .ref_hold  (ref_hold),
        .cmd_valid (r_cmd_valid),
        .cmd_ready (c_cmd_ready[0]),
        .cmd_we    (r_cmd_we),
        .cmd_addr  (r_cmd_addr),
        .cmd_len   (r_cmd_len),
        .rd_valid  (c_rd_valid[0]),
        .rd_data   (c_rd_data[15:0])
    );

    sdram_burst #(
        .NPORTS      (2),
        .PRIO        (1),
        .CLK_MHZ     (CLK_MHZ),
        .CAS_LATENCY (CAS_LATENCY),
        .T_INIT_US   (T_INIT_US),
        .CAL_EN      (CAL_EN),
        .REF_HOLD_MAX (REF_HOLD_MAX)
    ) u_sdram (
        .clk         (clk),
        .rst_n       (rst_n),
        .cmd_valid   ({cmd_valid, r_cmd_valid}),
        .cmd_ready   (c_cmd_ready),
        .cmd_we      ({cmd_we, r_cmd_we}),
        .cmd_addr    ({cmd_addr, r_cmd_addr}),
        .cmd_len     ({cmd_len, r_cmd_len}),
        .wr_valid    ({wr_valid, 1'b0}),
        .wr_ready    (c_wr_ready),
        .wr_data     ({wr_data, 16'h0000}),
        .wr_be       ({wr_be, 2'b00}),
        .rd_valid    (c_rd_valid),
        .rd_data     (c_rd_data),
        .rd_last     (c_rd_last),
        .init_done   (init_done),
        .cal_req     (cal_req),
        .cal_busy    (cal_busy),
        .cal_ok      (cal_ok),
        .cal_tap     (cal_tap),
        .cal_edge    (cal_edge),
        .cal_lat     (cal_lat),
        .sdram_cke   (sdram_cke),
        .sdram_cs_n  (sdram_cs_n),
        .sdram_ras_n (sdram_ras_n),
        .sdram_cas_n (sdram_cas_n),
        .sdram_we_n  (sdram_we_n),
        .sdram_ba    (sdram_ba),
        .sdram_a     (sdram_a),
        .sdram_dqm   (sdram_dqm),
        .sdram_dq_o  (sdram_dq_o),
        .sdram_dq_oe (sdram_dq_oe),
        .dq_rise     (dq_rise),
        .dq_fall     (dq_fall),
        .dly_tap     (dly_tap),
        .dly_ld      (dly_ld),
        .ref_hold    (ref_hold)
    );

    assign cmd_ready = c_cmd_ready[1];
    assign wr_ready  = c_wr_ready[1];
    assign rd_valid  = c_rd_valid[1];
    assign rd_data   = c_rd_data[31:16];
    assign rd_last   = c_rd_last[1];
endmodule
