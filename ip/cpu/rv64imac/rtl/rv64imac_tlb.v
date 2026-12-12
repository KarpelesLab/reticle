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
//            decides. `sel` is the same lookup as one bit per entry: at
//            most one is set, since the entries never overlap.
//   read     combinational, the lookup's second half on its own: given
//            `rsel`, a `sel` the core registered a clock or more ago,
//            and `rvpn`, the address it was for, `rppn` and `rperm` are
//            what `ppn` and `perm` were then, as long as no fill or flush
//            has touched the entry since. This splits the lookup across
//            a register: the tag comparison in one clock, the selection
//            of the physical page in the next. `wslot` is the entry a
//            fill writes, one bit per entry, so that the core can select
//            what it has just filled. `eperm` is every entry's {D, A, U,
//            X, W, R}, so that the core can check each before selecting.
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
//   ASID change without a flush. Which entries those are is registered,
//   so the core raises `asid_new` with the edge `asid` changes on, and in
//   the clock after it every lookup misses.
//
//   Sum-addressed lookup (`SUMVPN = 1`): `sel` is found for the page of
//   `va` + the sign extension `vneg` + the carry `vc` (the address's bits
//   38:12, as rs1 + a 12-bit immediate makes them), without that sum's
//   carry chain: a tag equals a sum exactly when each bit's carry in, as
//   `va ^ b ^ tag` needs it, is the carry out of the bit below as the tag
//   makes it, and the carry into the first bit of each field compared is
//   the real one (`vc`, or an AND or OR of `va`'s bits below, since the
//   other addend is all ones or all zeros). `hit`, `ppn` and `perm` are
//   still of `vpn`, which the core then gives the sum itself.
//
// What it does not do
//   Nothing kept across a matching flush.
module rv64imac_tlb #(
    // log2 of the number of entries.
    parameter BITS  = 2,
    // Width of the ASID tag.
    parameter ASIDW = 16,
    // `sel` from `va`, `vneg` and `vc` rather than from `vpn` (above).
    parameter SUMVPN = 0
) (
    input  wire             clk,
    input  wire             rst_n,
    input  wire             flush,
    input  wire             flush_all,   // flush every entry, not just `fasid`
    input  wire [ASIDW-1:0] fasid,       // the ASID an ASID-specific flush names

    input  wire [26:0]      vpn,
    input  wire [26:0]      va,          // with SUMVPN: vpn = va + {27{vneg}} + vc
    input  wire             vneg,
    input  wire             vc,
    input  wire [ASIDW-1:0] asid,        // the current satp.ASID, for the lookup
    input  wire             asid_new,    // `asid` may change on this edge
    output reg              hit,
    output reg  [43:0]      ppn,
    output reg  [5:0]       perm,
    output wire [(1<<BITS)-1:0] sel,

    input  wire [(1<<BITS)-1:0] rsel,
    input  wire [26:0]      rvpn,
    output reg  [43:0]      rppn,
    output reg  [5:0]       rperm,
    output wire [(1<<BITS)-1:0] wslot,
    output wire [(1<<BITS)*6-1:0] eperm,  // every entry's {D, A, U, X, W, R}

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

    // The 4 KiB page within an entry's range that holds the address whose
    // index is `v`: a superpage's low page-number bits come from `v`, and
    // a Svnapot leaf (64 KiB, level 0) takes its low four from `v` too.
    function [43:0] page;
        input [1:0]  lvl;
        input        napot;
        input [43:0] p;
        input [26:0] v;
        begin
            page = (lvl == 2'd2) ? {p[43:18], v[17:0]}
                 : (lvl == 2'd1) ? {p[43:9], v[8:0]}
                 : napot         ? {p[43:4], v[3:0]}
                 :                 p;
        end
    endfunction

    reg [BITS-1:0] victim;

    // For SUMVPN: the carry into each field's first bit (0, 4, 9, 18) of
    // va + {27{vneg}} + vc. Adding all ones carries out of a field unless
    // it and the carry in are all zero; adding zeros, only if it is all
    // ones and the carry in is one.
    wire s_c4  = vneg ? (vc | (|va[3:0]))  : (vc & (&va[3:0]));
    wire s_c9  = vneg ? (vc | (|va[8:0]))  : (vc & (&va[8:0]));
    wire s_c18 = vneg ? (vc | (|va[17:0])) : (vc & (&va[17:0]));

    wire [N-1:0]    match;
    wire [N*44-1:0] ppns;
    wire [N*44-1:0] rppns;
    wire [N*6-1:0]  perms;

    assign sel   = match;
    assign eperm = perms;
    genvar wi;
    generate
        for (wi = 0; wi < N; wi = wi + 1) begin : g_wslot
            assign wslot[wi] = (victim == wi);
        end
    endgenerate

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
            // Whether the entry belongs to the current address space, kept
            // a clock ahead of the lookup instead of compared in it: the
            // comparison is between registers alone, and in the lookup it
            // sat beside the tag's on the fetch's longest path. It is
            // made from the entry being written when this one is filled,
            // and so is right from the clock after a fill. On the edge
            // `asid` changes (`asid_new`) every entry is taken as foreign
            // for one clock, so a lookup then can miss, and walk, but
            // never hit an entry of the old address space.
            reg asid_ok;
            always @(posedge clk or negedge rst_n) begin
                if (!rst_n)                      asid_ok <= 1'b0;
                else if (asid_new)               asid_ok <= 1'b0;
                else if (we && (victim == gi))   asid_ok <= wglobal | (wasid == asid);
                else                             asid_ok <= e_global | (e_asid == asid);
            end

            // With SUMVPN, bit i of the sum is the tag's exactly when the
            // carry into i is `s_x[i]`; it is, given the bits below match,
            // when it is `s_g[i-1]`, and at a field's first bit when it is
            // the real carry.
            wire [26:0] s_b = {27{vneg}};
            wire [26:0] s_x = va ^ s_b ^ e_vpn;
            wire [26:0] s_g = (va & s_b) | ((va | s_b) & ~e_vpn);
            wire [26:0] s_k = s_x ^ {s_g[25:0], vc};   // 0 where a bit holds
            wire        s_f18 = ~(|s_k[26:19]) & (s_x[18] == s_c18);
            wire        s_f9  = ~(|s_k[17:10]) & (s_x[9] == s_c9);
            wire        s_f4  = ~(|s_k[8:5])   & (s_x[4] == s_c4);
            wire        s_f0  = ~(|s_k[3:0]);
            wire        m_hi  = (SUMVPN != 0) ? s_f18 : (e_vpn[26:18] == vpn[26:18]);
            wire        m_mid = (SUMVPN != 0) ? s_f9  : (e_vpn[17:9] == vpn[17:9]);
            wire        m_nap = (SUMVPN != 0) ? s_f4  : (e_vpn[8:4] == vpn[8:4]);
            wire        m_lo  = (SUMVPN != 0) ? s_f0  : (e_vpn[3:0] == vpn[3:0]);
            assign match[gi] = v & asid_ok & m_hi
                             & ((e_lvl == 2'd2) | m_mid)
                             & ((e_lvl != 2'd0) | (m_nap & (e_napot | m_lo)));
            assign ppns[gi*44 +: 44]  = page(e_lvl, e_napot, e_ppn, vpn);
            assign rppns[gi*44 +: 44] = page(e_lvl, e_napot, e_ppn, rvpn);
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

    // The read port: the same selection, by a registered `rsel`.
    reg [N*44-1:0] rsh_p;
    reg [N*6-1:0]  rsh_q;
    reg [N-1:0]    rsh_m;
    integer j;
    always @(*) begin
        rppn  = 44'd0;
        rperm = 6'd0;
        rsh_p = rppns;
        rsh_q = perms;
        rsh_m = rsel;
        for (j = 0; j < N; j = j + 1) begin
            rppn  = rppn  | (rsh_p[43:0] & {44{rsh_m[0]}});
            rperm = rperm | (rsh_q[5:0]  & {6{rsh_m[0]}});
            rsh_p = rsh_p >> 44;
            rsh_q = rsh_q >> 6;
            rsh_m = rsh_m >> 1;
        end
    end

    always @(posedge clk or negedge rst_n) begin
        if (!rst_n)  victim <= {BITS{1'b0}};
        else if (we) victim <= victim + 1'b1;
    end
endmodule
