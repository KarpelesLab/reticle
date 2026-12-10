// rv64imac_harness — `rv64imac` behind four pins, for measuring it.
//
// Not part of the package's sources: the same thing
// `testdata/fpga/rv32imac/rv32imac_harness.v` is around `rv32imac`.
// Every input of the core comes out of a shift register fed from `din`
// and every output goes into a register whose bits are XORed down to
// `dout`, so the build keeps all of the core, and its timing is the
// core's own register-to-register paths plus the one level of registers
// a real neighbour would also present.
//
// What the harness itself adds to the figures: 243 flip-flops of input
// shift register (both read buses, both readies, both bus-error lines,
// four interrupt lines, `mtime`, and the DMI request and resp_ready), 306
// of output register (the bus, the debug pins, and the DMI response) and
// one for `dout`, and the XOR tree. The DMI is carried so that a DEBUG=1
// build keeps the DM — unconnected DMI inputs would let synthesis fold it
// and the hart-side debug logic away.
//
// With `--param EXT_ZKR=1` the 32-bit `seed` port is carried too, at the
// end of the input shift register (in_q[274:243]), and `seed_rd` at the
// head of the output register; with EXT_ZKR = 0 the core reads neither, and
// those bits fold away.
//
// The parameters are the core's, passed through, for `--param`.
module rv64imac_harness #(
    parameter EXT_M       = 1,
    parameter DIVIDER     = 1,
    parameter MUL_FAST    = 1,
    parameter EXT_A       = 1,
    parameter EXT_C       = 1,
    parameter BRANCH_PRED = 2,
    parameter BHT_BITS    = 6,
    parameter TLB_BITS    = 2,
    // PMP entries, off (0) by default; `--param PMP_REGIONS=16` measures a
    // build with PMP.
    parameter PMP_REGIONS = 0,
    // Sstc, off by default; `--param EXT_SSTC=1` measures a build with it.
    parameter EXT_SSTC    = 0,
    // Hardware triggers (Sdtrig), off by default; `--param TRIGGERS=2`
    // measures a build with two triggers.
    parameter TRIGGERS    = 0,
    // The hart-side debug module, off by default; `--param DEBUG=1`
    // measures a build with debug mode, dcsr/dpc and the DM instantiated.
    parameter DEBUG       = 0,
    // Zkr's `seed` CSR, off by default; `--param EXT_ZKR=1` measures it.
    parameter EXT_ZKR     = 0,
    // The optional caches, off by default so the figures are the core's own;
    // `--param ICACHE=1 --param DCACHE=1` measures a cached build.
    parameter ICACHE      = 0,
    parameter DCACHE      = 0
) (
    input  wire clk,
    input  wire rst_n,
    input  wire din,
    output reg  dout
);
    reg [274:0] in_q;

    wire [63:0] imem_addr;
    wire        imem_req;
    wire [63:0] dmem_addr;
    wire        dmem_req;
    wire        dmem_we;
    wire [7:0]  dmem_be;
    wire [63:0] dmem_wdata;
    wire [63:0] dbg_pc;
    wire        dbg_retire;
    wire        dbg_trap;
    wire        sleep;
    // The DMI side, driven from the shift register and registered out, so a
    // DEBUG=1 build keeps the DM and its hart-side logic (unconnected DMI
    // inputs would let synthesis fold both away).
    wire        dmi_req_ready;
    wire        dmi_resp_valid;
    wire [31:0] dmi_resp_data;
    wire [1:0]  dmi_resp_op;
    wire        seed_rd;

    rv64imac #(
        .RESET_VECTOR (64'h0),
        .EXT_M        (EXT_M),
        .DIVIDER      (DIVIDER),
        .MUL_FAST     (MUL_FAST),
        .EXT_A        (EXT_A),
        .EXT_C        (EXT_C),
        .BRANCH_PRED  (BRANCH_PRED),
        .BHT_BITS     (BHT_BITS),
        .TLB_BITS     (TLB_BITS),
        .PMP_REGIONS  (PMP_REGIONS),
        .EXT_SSTC     (EXT_SSTC),
        .TRIGGERS     (TRIGGERS),
        .DEBUG        (DEBUG),
        .EXT_ZKR      (EXT_ZKR),
        .ICACHE       (ICACHE),
        .DCACHE       (DCACHE),
        .RVFI         (0)
    ) u_cpu (
        .clk            (clk),
        .rst_n          (rst_n),
        .imem_addr      (imem_addr),
        .imem_req       (imem_req),
        .imem_ready     (in_q[0]),
        .imem_rdata     (in_q[64:1]),
        .imem_err       (in_q[198]),
        .dmem_addr      (dmem_addr),
        .dmem_req       (dmem_req),
        .dmem_we        (dmem_we),
        .dmem_be        (dmem_be),
        .dmem_wdata     (dmem_wdata),
        .dmem_ready     (in_q[65]),
        .dmem_rdata     (in_q[129:66]),
        .dmem_err       (in_q[199]),
        .irq_timer      (in_q[130]),
        .irq_software   (in_q[131]),
        .irq_external   (in_q[132]),
        .irq_s_external (in_q[133]),
        .mtime          (in_q[197:134]),
        .seed           (in_q[274:243]),
        .seed_rd        (seed_rd),
        .dbg_pc         (dbg_pc),
        .dbg_retire     (dbg_retire),
        .dbg_trap       (dbg_trap),
        .sleep          (sleep),
        .dmi_req_valid  (in_q[200]),
        .dmi_req_ready  (dmi_req_ready),
        .dmi_req_addr   (in_q[207:201]),
        .dmi_req_op     (in_q[209:208]),
        .dmi_req_data   (in_q[241:210]),
        .dmi_resp_valid (dmi_resp_valid),
        .dmi_resp_ready (in_q[242]),
        .dmi_resp_data  (dmi_resp_data),
        .dmi_resp_op    (dmi_resp_op)
    );

    reg [306:0] out_q;

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            in_q  <= 275'd0;
            out_q <= 307'd0;
            dout  <= 1'b0;
        end else begin
            in_q  <= {in_q[273:0], din};
            out_q <= {seed_rd, dmi_resp_op, dmi_resp_data, dmi_resp_valid, dmi_req_ready,
                      sleep, dbg_trap, dbg_retire, dbg_pc, dmem_wdata, dmem_be, dmem_we,
                      dmem_req, dmem_addr, imem_req, imem_addr};
            dout  <= ^out_q;
        end
    end
endmodule
