// rv64imac_icache — the read-only instruction cache, a thin wrapper on
// `rv64imac_cache`. STANDALONE: not yet wired into `rv64imac.v`.
//
// Hart side is the core's `imem_*` with the directions flipped: the core
// drives `imem_req` / `imem_addr` and this answers on `imem_ready` /
// `imem_rdata`, the same handshake (hold the request until a rising edge
// sees ready, and that edge is the transfer). It is read-only: the engine's
// write datapath is tied off (`c_we` low), every fetch is cacheable, and
// each line fills a doubleword per transfer reading whole doublewords.
//
// `inval` is FENCE.I: assert it while fetch is quiet (the fence drains the
// pipeline) to drop every cached line, so a later fetch of self-modified
// code reads memory afresh.
//
// Memory side (`mem_*`) chains to whatever answered the core's `imem_*`
// before. See `rv64imac_cache` for the full contract.
module rv64imac_icache #(
    parameter SETS       = 64,
    parameter WAYS       = 2,
    parameter LINE_WORDS = 4
) (
    input  wire        clk,
    input  wire        rst_n,

    // FENCE.I: invalidate every line while fetch is idle.
    input  wire        inval,

    // Hart-facing: the core's `imem_*`, directions flipped.
    input  wire        imem_req,
    input  wire [63:0] imem_addr,
    output wire        imem_ready,
    output wire [63:0] imem_rdata,

    // Memory-facing: the same handshake to the next level.
    output wire        mem_req,
    output wire [63:0] mem_addr,
    input  wire        mem_ready,
    input  wire [63:0] mem_rdata
);
    // The engine's write side is unused for a read-only port.
    wire        mem_we_unused;
    wire [7:0]  mem_be_unused;
    wire [63:0] mem_wdata_unused;

    rv64imac_cache #(
        .SETS       (SETS),
        .WAYS       (WAYS),
        .LINE_WORDS (LINE_WORDS)
    ) engine (
        .clk         (clk),
        .rst_n       (rst_n),
        .c_inval     (inval),
        .c_cacheable (1'b1),
        .c_req       (imem_req),
        .c_we        (1'b0),
        .c_be        (8'hFF),
        .c_addr      (imem_addr),
        .c_xaddr     (64'd0),
        .c_wdata     (64'd0),
        .c_ready     (imem_ready),
        .c_rdata     (imem_rdata),
        .mem_req     (mem_req),
        .mem_we      (mem_we_unused),
        .mem_be      (mem_be_unused),
        .mem_addr    (mem_addr),
        .mem_wdata   (mem_wdata_unused),
        .mem_ready   (mem_ready),
        .mem_rdata   (mem_rdata)
    );
endmodule
