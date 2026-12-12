// rv64imac_dcache — the data cache, a thin wrapper on `rv64imac_cache`.
// STANDALONE: not yet wired into `rv64imac.v`.
//
// Hart side is the core's `dmem_*` with the directions flipped: the core
// drives `dmem_req` / `dmem_addr` / `dmem_we` / `dmem_be` / `dmem_wdata`
// and this answers on `dmem_ready` / `dmem_rdata`, the same handshake. On a
// read the whole doubleword comes back on `dmem_rdata` and the core takes
// its own lanes; `dmem_be` still carries the access's own lanes so a
// bypassed device read can decode them.
//
// Write-through, no write-allocate (see `rv64imac_cache` for why this keeps
// the LR/SC reservation model intact): a write hit updates the line and
// goes through to memory, a write miss only goes through.
//
// `cacheable` low bypasses the cache (MMIO / device window): the request is
// forwarded to memory with its byte lanes unchanged and nothing is cached,
// so a device's read side effects and a reservation on a device doubleword
// behave exactly as without the cache. `inval` is SFENCE.VMA and a write to
// `satp`: assert it while the data port is quiet to drop every line.
//
// Memory side (`mem_*`) chains to whatever answered the core's `dmem_*`
// before. See `rv64imac_cache` for the full contract.
module rv64imac_dcache #(
    parameter SETS       = 64,
    parameter WAYS       = 2,
    parameter LINE_WORDS = 4,
    // The engine's EARLY (tags in block RAM read a clock ahead on
    // `dmem_xaddr`); 0 is the engine as the I-cache has it.
    parameter EARLY      = 1
) (
    input  wire        clk,
    input  wire        rst_n,

    // SFENCE.VMA / `satp` write: invalidate every line while idle.
    input  wire        inval,
    // Low for an uncacheable (device / MMIO) access: bypass the cache.
    input  wire        cacheable,

    // Hart-facing: the core's `dmem_*`, directions flipped.
    input  wire        dmem_req,
    input  wire        dmem_we,
    input  wire [7:0]  dmem_be,
    input  wire [63:0] dmem_addr,
    // The address the next request may carry (the core's X stage's).
    input  wire [63:0] dmem_xaddr,
    input  wire [63:0] dmem_wdata,
    output wire        dmem_ready,
    output wire [63:0] dmem_rdata,

    // Memory-facing: the same handshake to the next level.
    output wire        mem_req,
    output wire        mem_we,
    output wire [7:0]  mem_be,
    output wire [63:0] mem_addr,
    output wire [63:0] mem_wdata,
    input  wire        mem_ready,
    input  wire [63:0] mem_rdata
);
    rv64imac_cache #(
        .SETS       (SETS),
        .WAYS       (WAYS),
        .LINE_WORDS (LINE_WORDS),
        .EARLY      (EARLY)
    ) engine (
        .clk         (clk),
        .rst_n       (rst_n),
        .c_inval     (inval),
        .c_cacheable (cacheable),
        .c_req       (dmem_req),
        .c_we        (dmem_we),
        .c_be        (dmem_be),
        .c_addr      (dmem_addr),
        .c_xaddr     (dmem_xaddr),
        .c_wdata     (dmem_wdata),
        .c_ready     (dmem_ready),
        .c_rdata     (dmem_rdata),
        .mem_req     (mem_req),
        .mem_we      (mem_we),
        .mem_be      (mem_be),
        .mem_addr    (mem_addr),
        .mem_wdata   (mem_wdata),
        .mem_ready   (mem_ready),
        .mem_rdata   (mem_rdata)
    );
endmodule
