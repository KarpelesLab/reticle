// vr4300_tlb — the 32 joint entries of the VR4300's translation buffer.
//
// What it does
//   Holds 32 entries, each mapping a pair of pages: a region, a virtual
//   page number of the pair, an address space number, a global bit, a
//   page mask and two frames. It answers three questions.
//
//     lookup   which entry, if any, matches a region, a page number and
//              an address space number. An entry matches when its region
//              is the address's, its page number equals the address's in
//              every bit its mask does not cover, and it is global or its
//              address space number is the one asked for. The
//              lowest-numbered match wins. `hit` and `hidx` are
//              registered: they answer what was asked on the edge
//              before, so the 32 comparisons and the reading of the
//              entry they pick are two paths and not one.
//              (Combinational, with the read behind them in one cycle,
//              they were the core's latest path from its first build.)
//     read     the whole entry at `ridx`, combinationally.
//     write    on a rising edge with `we`, entry `widx` takes the fields
//              on the `w*` ports.
//
//   The page mask is kept as six bits, one per pair of mask bits, which
//   is all a VR4300 entry keeps of the twelve written (README.md says
//   where that is measured). The page number is stored with the bits its
//   mask covers already cleared, so a read gives them back as zeros.
//
//   The match fields are flip-flops, because all 32 are compared at
//   once; the whole entry is also in `ram`, read at one address, which
//   is distributed RAM. `raddr_sel` picks that address: the entry the
//   last lookup matched while a translation is being made, `ridx`
//   otherwise.
//
// What it does not do
//   It does not detect two entries matching one address. The part's
//   behaviour then is undefined (and it has a shutdown bit for it); here
//   the lower-numbered entry is used.
//
//   The match fields reset to zero. `ram` has no reset — a simulation
//   must clear it, as it must the processor's registers — so after reset
//   every entry matches page zero of address space zero and holds
//   whatever frames the RAM powers up with. Software that uses the TLB
//   writes all 32 entries first, on this core as on the part.
module vr4300_tlb #(
    // 1 arms the save-state restore. The capture `ss_o`/`save_dout` and
    // the clock enable `ce` are present either way; at the default 0 the
    // restore writes are compile-time dead, so the entry RAM keeps
    // inferring as a one-write-port RAM.
    parameter SS_ENABLE = 0
) (
    input  wire        clk,
    input  wire        rst_n,
    // Clock enable: low holds every entry and the registered lookup, so
    // the core's `ce` pauses the buffer with the rest of it.
    input  wire        ce,

    // Write one entry.
    input  wire        we,
    input  wire [4:0]  widx,
    input  wire [5:0]  wmask,     // one bit per pair of PageMask bits
    input  wire [1:0]  wr,        // region, address bits 63:62
    input  wire [26:0] wvpn2,     // address bits 39:13
    input  wire [7:0]  wasid,
    input  wire        wg,
    input  wire [24:0] wlo0,      // EntryLo bits 25:1: frame, C, D, V
    input  wire [24:0] wlo1,

    // Look an address up.
    input  wire [1:0]  lr,
    input  wire [26:0] lvpn2,
    input  wire [7:0]  lasid,
    output wire        hit,
    output wire [4:0]  hidx,

    // Read one entry: the matching one, or the one at `ridx`.
    input  wire        raddr_sel,
    input  wire [4:0]  ridx,
    output wire [5:0]  rmask,
    output wire [1:0]  rr,
    output wire [26:0] rvpn2,
    output wire [7:0]  rasid,
    output wire        rg,
    output wire [24:0] rlo0,
    output wire [24:0] rlo1,

    // Save-state. The registered lookup (`hit_q`, `first_q`) is a handful
    // of bits and rides the core's `ss_*` vector: `ss_o` is {hit_q,
    // first_q}, restored from `ss_i` on `ss_we`. The 32 entries are far
    // too wide for a parallel port, so they stream one at a time: with
    // `save_addr` selecting an entry, `save_dout` is its 94 bits — the
    // same {mask, r, vpn2, asid, g, lo0, lo1} the RAM holds — and raising
    // `save_we` (with `ce` low) writes `save_din` into both the RAM and
    // that entry's match flip-flops at once, keeping the two faces of an
    // entry in step. Every such write is gated by SS_ENABLE.
    output wire [5:0]  ss_o,
    input  wire [5:0]  ss_i,
    input  wire        ss_we,
    input  wire [4:0]  save_addr,
    input  wire        save_we,
    input  wire [93:0] save_din,
    output wire [93:0] save_dout
);
    wire ss_load = (SS_ENABLE != 0) & ss_we;
    wire save_ld = (SS_ENABLE != 0) & save_we;
    // Each mask bit covers two bits of the page number.
    function [11:0] spread;
        input [5:0] m;
        begin
            spread = {m[5], m[5], m[4], m[4], m[3], m[3],
                      m[2], m[2], m[1], m[1], m[0], m[0]};
        end
    endfunction

    wire [26:0] wvpn2_kept = wvpn2 & ~{15'd0, spread(wmask)};

    // -----------------------------------------------------------------
    // The match fields, one set of flip-flops per entry.
    // -----------------------------------------------------------------
    wire [31:0] match;

    genvar gi;
    generate
        for (gi = 0; gi < 32; gi = gi + 1) begin : g_entry
            reg [5:0]  mask;
            reg [1:0]  r;
            reg [26:0] vpn2;
            reg [7:0]  asid;
            reg        g;

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    mask <= 6'd0;
                    r    <= 2'd0;
                    vpn2 <= 27'd0;
                    asid <= 8'd0;
                    g    <= 1'b0;
                end else if (save_ld && (save_addr == gi)) begin
                    // The same {mask, r, vpn2, asid, g} fields the RAM
                    // write below stores in save_din[93:50].
                    mask <= save_din[93:88];
                    r    <= save_din[87:86];
                    vpn2 <= save_din[85:59];
                    asid <= save_din[58:51];
                    g    <= save_din[50];
                end else if (ce && we && widx == gi) begin
                    mask <= wmask;
                    r    <= wr;
                    vpn2 <= wvpn2_kept;
                    asid <= wasid;
                    g    <= wg;
                end
            end

            wire [26:0] diff = (vpn2 ^ lvpn2) & ~{15'd0, spread(mask)};
            assign match[gi] = (r == lr) & (diff == 27'd0)
                             & (g | (asid == lasid));
        end
    endgenerate

    // Isolate the least significant matching entry, then encode its
    // index. With no match, both the isolated bit and index are zero.
    wire [31:0] lowest = match & (~match + 32'd1);
    wire [4:0] first = { |(lowest & 32'hffff0000),
                         |(lowest & 32'hff00ff00),
                         |(lowest & 32'hf0f0f0f0),
                         |(lowest & 32'hcccccccc),
                         |(lowest & 32'haaaaaaaa) };

    reg       hit_q;
    reg [4:0] first_q;
    always @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            hit_q   <= 1'b0;
            first_q <= 5'd0;
        end else if (ss_load) begin
            {hit_q, first_q} <= ss_i;
        end else if (ce) begin
            hit_q   <= |match;
            first_q <= first;
        end
    end

    assign hit  = hit_q;
    assign hidx = first_q;
    assign ss_o = {hit_q, first_q};

    // -----------------------------------------------------------------
    // The whole entry, for the frames and for TLBR.
    // -----------------------------------------------------------------
    reg [93:0] ram [0:31];

    // The save port borrows the one write port as a single muxed write
    // statement (one address, one datum, one enable), the way the SNES
    // cartridge-SRAM and ppu2c02 OAM ports do, so the entry RAM stays a
    // one-write-port RAM and does not fall back to flip-flops. Splitting
    // this into two `if`/`else if` write statements de-RAMs it even when
    // the save path is dead. At SS_ENABLE = 0 `save_ld` is constant zero,
    // so the mux folds to `if (ce && we) ram[widx] <= {...}`.
    wire        ram_we = save_ld ? 1'b1      : (ce & we);
    wire [4:0]  ram_wa = save_ld ? save_addr : widx;
    wire [93:0] ram_wd = save_ld ? save_din
                                 : {wmask, wr, wvpn2_kept, wasid, wg, wlo0, wlo1};
    always @(posedge clk) begin
        if (ram_we) ram[ram_wa] <= ram_wd;
    end

    assign save_dout = (SS_ENABLE != 0) ? ram[save_addr] : 94'd0;

    wire [4:0]  raddr = raddr_sel ? first_q : ridx;
    wire [93:0] rd    = ram[raddr];

    assign rmask = rd[93:88];
    assign rr    = rd[87:86];
    assign rvpn2 = rd[85:59];
    assign rasid = rd[58:51];
    assign rg    = rd[50];
    assign rlo0  = rd[49:25];
    assign rlo1  = rd[24:0];
endmodule
