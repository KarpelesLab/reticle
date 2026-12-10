// rv64imac_tlb — a small fully associative translation buffer for Sv39.
//
// What it does
//   Holds 2^BITS leaf translations, each a virtual page number (VA bits
//   38:12), the level the walk found the leaf at (0 a 4 KiB page, 1 a
//   2 MiB megapage, 2 a 1 GiB gigapage), a NAPOT bit (a 64 KiB Svnapot
//   leaf, sixteen pages), the leaf's physical page number and its
//   permission bits D, A, U, X, W, R. `rv64imac` keeps two, one in front
//   of the fetch and one in front of the data port.
//
//   lookup   combinational: `hit` when a valid entry covers `vpn` at its
//            level, and then `ppn` is the physical page number of the
//            4 KiB page that contains the address (a superpage's low
//            page-number bits come from `vpn`) and `perm` the entry's
//            {D, A, U, X, W, R}. Nothing here checks the permissions:
//            whether they allow an access depends on the privilege mode,
//            SUM and MXR at the time of the access, which the core
//            decides.
//   fill     on a rising edge with `we`, the entry `wvpn` / `wlvl` /
//            `wppn` / `wperm` is written into the next slot in round
//            robin, and on the same edge every valid entry whose range
//            overlaps the new one is invalidated, so that two entries
//            never cover one address and the lookup never has to choose.
//   flush    on a rising edge with `flush`: with `flush_all` every entry
//            is invalidated; otherwise only entries whose ASID is `fasid`
//            and every global (G-bit) entry, which belongs to all address
//            spaces and so is never kept by an ASID-specific SFENCE.VMA.
//
//   Only leaves that a walk accepted are filled: valid, not reserved,
//   A set, a superpage aligned. So a stale entry can only make an access
//   that the page table now permits look forbidden, and the core then
//   walks again rather than trapping on what the buffer says.
//
//   ASIDs: each entry carries the ASID it was filled under and its leaf's
//   global bit. A lookup hits only a global entry or one whose ASID is the
//   current `asid`, so entries of other address spaces survive a `satp`
//   ASID change without a flush.
//
// What it does not do
//   Nothing kept across a matching flush.
module rv64imac_tlb #(
    // log2 of the number of entries.
    parameter BITS  = 2,
    // Width of the ASID tag.
    parameter ASIDW = 16
) (
    input  wire             clk,
    input  wire             rst_n,
    input  wire             flush,
    input  wire             flush_all,   // flush every entry, not just `fasid`
    input  wire [ASIDW-1:0] fasid,       // the ASID an ASID-specific flush names

    input  wire [26:0]      vpn,
    input  wire [ASIDW-1:0] asid,        // the current satp.ASID, for the lookup
    output reg              hit,
    output reg  [43:0]      ppn,
    output reg  [5:0]       perm,

    input  wire             we,
    input  wire [26:0]      wvpn,
    input  wire [1:0]       wlvl,
    input  wire             wnapot,  // a 64 KiB Svnapot leaf (16 contiguous pages)
    input  wire [ASIDW-1:0] wasid,
    input  wire             wglobal, // the leaf's G bit
    input  wire [43:0]      wppn,
    input  wire [5:0]       wperm
);
    localparam N = 1 << BITS;

    reg [BITS-1:0] victim;

    wire [N-1:0]    match;
    wire [N*44-1:0] ppns;
    wire [N*6-1:0]  perms;

    genvar gi;
    generate
        for (gi = 0; gi < N; gi = gi + 1) begin : g_entry
            reg              v;
            reg [26:0]       e_vpn;
            reg [1:0]        e_lvl;
            reg              e_napot;
            reg [ASIDW-1:0]  e_asid;
            reg              e_global;
            reg [43:0]       e_ppn;
            reg [5:0]        e_perm;

            // Covers `vpn` under the current ASID: the level-2 index
            // always, the level-1 index below a gigapage, the level-0 index
            // below a megapage; and the entry is global or its ASID is the
            // current one. A Svnapot leaf (64 KiB, level 0) covers sixteen
            // pages: the low four bits of the level-0 index are don't-cares,
            // and the physical page takes them from `vpn`.
            assign match[gi] = v & (e_global | (e_asid == asid))
                             & (e_vpn[26:18] == vpn[26:18])
                             & ((e_lvl == 2'd2) | (e_vpn[17:9] == vpn[17:9]))
                             & ((e_lvl != 2'd0) | (e_napot ? (e_vpn[8:4] == vpn[8:4])
                                                           : (e_vpn[8:0] == vpn[8:0])));
            assign ppns[gi*44 +: 44] = (e_lvl == 2'd2) ? {e_ppn[43:18], vpn[17:0]}
                                     : (e_lvl == 2'd1) ? {e_ppn[43:9], vpn[8:0]}
                                     : e_napot         ? {e_ppn[43:4], vpn[3:0]}
                                     :                   e_ppn;
            assign perms[gi*6 +: 6] = e_perm;

            // Overlaps the entry being filled: compared at the coarser of
            // the two levels, and with a NAPOT entry's low four index bits
            // taken as don't-cares on either side.
            wire big = (e_lvl == 2'd2) | (wlvl == 2'd2);
            wire mid = (e_lvl != 2'd0) | (wlvl != 2'd0);
            wire nap = e_napot | wnapot;
            // Only entries a lookup could confuse with the new one need go:
            // the same ASID, or either side global (a lookup matches a
            // global entry under any ASID).
            wire asid_rel = e_global | wglobal | (e_asid == wasid);
            wire overlap = asid_rel
                         & (e_vpn[26:18] == wvpn[26:18])
                         & (big | (e_vpn[17:9] == wvpn[17:9]))
                         & (mid | (nap ? (e_vpn[8:4] == wvpn[8:4])
                                       : (e_vpn[8:0] == wvpn[8:0])));

            always @(posedge clk or negedge rst_n) begin
                if (!rst_n) begin
                    v        <= 1'b0;
                    e_vpn    <= 27'd0;
                    e_lvl    <= 2'd0;
                    e_napot  <= 1'b0;
                    e_asid   <= {ASIDW{1'b0}};
                    e_global <= 1'b0;
                    e_ppn    <= 44'd0;
                    e_perm   <= 6'd0;
                end else if (flush) begin
                    // Everything, or just this ASID and every global entry.
                    if (flush_all | e_global | (e_asid == fasid)) v <= 1'b0;
                end else if (we) begin
                    if (victim == gi) begin
                        v        <= 1'b1;
                        e_vpn    <= wvpn;
                        e_lvl    <= wlvl;
                        e_napot  <= wnapot;
                        e_asid   <= wasid;
                        e_global <= wglobal;
                        e_ppn    <= wppn;
                        e_perm   <= wperm;
                    end else if (overlap) begin
                        v <= 1'b0;
                    end
                end
            end
        end
    endgenerate

    // The one matching entry, if any: an OR over every entry of its
    // fields ANDed with its match, which needs no priority because the
    // fill keeps the entries disjoint.
    reg [N*44-1:0] sh_p;
    reg [N*6-1:0]  sh_q;
    reg [N-1:0]    sh_m;
    integer i;
    always @(*) begin
        hit  = (match != {N{1'b0}});
        ppn  = 44'd0;
        perm = 6'd0;
        sh_p = ppns;
        sh_q = perms;
        sh_m = match;
        for (i = 0; i < N; i = i + 1) begin
            ppn  = ppn  | (sh_p[43:0] & {44{sh_m[0]}});
            perm = perm | (sh_q[5:0]  & {6{sh_m[0]}});
            sh_p = sh_p >> 44;
            sh_q = sh_q >> 6;
            sh_m = sh_m >> 1;
        end
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)  victim <= {BITS{1'b0}};
        else if (we) victim <= victim + 1'b1;
    end
endmodule
