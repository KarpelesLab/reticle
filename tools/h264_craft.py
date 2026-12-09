#!/usr/bin/env python3
"""Writes small H.264 streams that libx264 never produces.

libx264 never writes an I_PCM macroblock, a memory_management_control_operation,
a reference picture list modification, a long-term reference, picture order
count types 0 or 1, or disable_deblocking_filter_idc 2. A decoder still has to
handle all of them, and so does the model. This writer makes streams that use
them, from the syntax of Rec. ITU-T H.264 clause 7.3 and nothing else; ffmpeg
then decodes them as a black box (tools/h264_streams.sh) and the model is held
to that like every other stream.

It writes only what it needs: I_PCM, Intra_4x4 macroblocks with every mode
predicted and no residual (so every mode is DC), P_L0_16x16 macroblocks with
a chosen ref_idx and mvd and no residual, I_PCM inside P slices, and P_Skip
runs. With no residual there is no CAVLC to get right here.

The same macroblocks can be written with CABAC (`Stream(cabac=True)`): the
arithmetic encoder is clause 9.3.4's, and each bin's ctxIdx is derived here
from 9.3.3.1 for just these macroblock types. That is what makes I_PCM
under CABAC -- the terminating bin, the alignment, the samples and the
encoder starting again (9.3.1.2) -- which libx264 does not write either.
`craft_cabac_b` takes it to B slices (`Stream.slice_b_cabac`): every B
mb_type and sub_mb_type with both lists' ref_idx and mvd, their
contexts worked out per 4x4 block of each list, and intra macroblocks
inside B slices.

The `craft_scl*` streams are made another way, because scaling lists
are only worth anything over real residuals, which this writer does not
make: they are a committed libx264 stream (`cqm_p_64x48`) whose slices are
kept bit for bit and whose parameter sets are rewritten, with the
scaling lists of 7.3.2.1.1.1 this file writes in place of the encoder's.
The slices then decode to other pictures than the encoder meant, which
does not matter: ffmpeg and the model are given the same bytes.

Usage: h264_craft.py NAME OUT.264      NAME is one of the STREAMS below
"""

import os
import sys


class BitWriter:
    def __init__(self):
        self.bits = []

    def u(self, n, v):
        for i in range(n - 1, -1, -1):
            self.bits.append((v >> i) & 1)

    def ue(self, v):
        v += 1
        n = v.bit_length()
        self.u(n - 1, 0)
        self.u(n, v)

    def se(self, v):
        self.ue(2 * v - 1 if v > 0 else -2 * v)

    def te(self, cmax, v):
        if cmax > 1:
            self.ue(v)
        else:
            self.u(1, 1 - v)

    def align_zero(self):
        while len(self.bits) % 8:
            self.bits.append(0)

    def trailing(self):
        self.bits.append(1)
        self.align_zero()

    def bytes(self):
        out = bytearray()
        for i in range(0, len(self.bits), 8):
            b = 0
            for bit in self.bits[i:i + 8]:
                b = (b << 1) | bit
            out.append(b)
        return bytes(out)


def escape(rbsp):
    out = bytearray()
    zeros = 0
    for b in rbsp:
        if zeros >= 2 and b <= 3:
            out.append(3)
            zeros = 0
        out.append(b)
        zeros = zeros + 1 if b == 0 else 0
    return bytes(out)


def nal(ref_idc, typ, bw):
    return b"\x00\x00\x00\x01" + bytes([(ref_idc << 5) | typ]) + escape(bw.bytes())


class CabacEncoder:
    """The arithmetic encoder of 9.3.4.2 to 9.3.4.5, writing into a
    BitWriter, with the context variables of 9.3.1.1."""

    def __init__(self, bw, slice_qp, table):
        import h264_cabac_tables as CT
        self.CT = CT
        self.bw = bw
        self.state = []
        self.mps = []
        qp = min(51, max(0, slice_qp))
        for (m, n) in CT.CTX_INIT[table][:460]:
            pre = min(126, max(1, ((m * qp) >> 4) + n))
            self.state.append(63 - pre if pre <= 63 else pre - 64)
            self.mps.append(0 if pre <= 63 else 1)
        self.start()

    def start(self):
        self.low = 0
        self.range = 510
        self.first = True
        self.outstanding = 0

    def put_bit(self, b):
        if self.first:
            self.first = False
        else:
            self.bw.u(1, b)
        while self.outstanding:
            self.bw.u(1, 1 - b)
            self.outstanding -= 1

    def renorm(self):
        while self.range < 256:
            if self.low < 256:
                self.put_bit(0)
            elif self.low >= 512:
                self.low -= 512
                self.put_bit(1)
            else:
                self.low -= 256
                self.outstanding += 1
            self.range <<= 1
            self.low <<= 1

    def decision(self, ctx, b):
        s = self.state[ctx]
        rlps = self.CT.RANGE_LPS[s][(self.range >> 6) & 3]
        self.range -= rlps
        if b != self.mps[ctx]:
            self.low += self.range
            self.range = rlps
            if s == 0:
                self.mps[ctx] = 1 - self.mps[ctx]
            self.state[ctx] = self.CT.TRANS_LPS[s]
        else:
            self.state[ctx] = self.CT.TRANS_MPS[s]
        self.renorm()

    def bypass(self, b):
        self.low <<= 1
        if b:
            self.low += self.range
        if self.low >= 1024:
            self.put_bit(1)
            self.low -= 1024
        elif self.low < 512:
            self.put_bit(0)
        else:
            self.low -= 512
            self.outstanding += 1

    def terminate(self, b):
        self.range -= 2
        if b:
            self.low += self.range
            # EncodeFlush: its last bit, a one, is rbsp_stop_one_bit at the
            # end of a slice and the bit before the alignment of I_PCM.
            self.range = 2
            self.renorm()
            self.put_bit((self.low >> 9) & 1)
            self.bw.u(2, ((self.low >> 7) & 3) | 1)
        else:
            self.renorm()


class Rng:
    """A fixed linear congruential generator, so the streams are reproducible."""

    def __init__(self, seed):
        self.s = seed & 0xFFFFFFFF

    def next(self, n):
        self.s = (self.s * 1103515245 + 12345) & 0xFFFFFFFF
        return (self.s >> 8) % n


class Stream:
    def __init__(self, w_mbs, h_mbs, poc_type=2, max_refs=4, log2_fn=4,
                 log2_poc=6, chroma_qp_offset=0, crop=None, poc_cycle=None,
                 cabac=False, reorder=None):
        self.cabac = cabac
        self.w = w_mbs
        self.h = h_mbs
        self.poc_type = poc_type
        self.max_refs = max_refs
        self.log2_fn = log2_fn
        self.log2_poc = log2_poc
        self.cqo = chroma_qp_offset
        self.crop = crop
        self.poc_cycle = poc_cycle or [2]
        self.reorder = reorder
        self.out = bytearray()
        self.headers()

    def headers(self):
        b = BitWriter()
        if self.cabac:
            b.u(8, 77)      # profile_idc: Main
            b.u(8, 0x40)    # constraint_set1
        else:
            b.u(8, 66)      # profile_idc: Baseline
            b.u(8, 0xC0)    # constraint_set0/1
        b.u(8, 30)          # level 3.0
        b.ue(0)             # seq_parameter_set_id
        b.ue(self.log2_fn - 4)
        b.ue(self.poc_type)
        if self.poc_type == 0:
            b.ue(self.log2_poc - 4)
        elif self.poc_type == 1:
            b.u(1, 0)       # delta_pic_order_always_zero_flag
            b.se(1)         # offset_for_non_ref_pic
            b.se(0)         # offset_for_top_to_bottom_field
            b.ue(len(self.poc_cycle))
            for v in self.poc_cycle:
                b.se(v)
        b.ue(self.max_refs)
        b.u(1, 0)           # gaps_in_frame_num_value_allowed_flag
        b.ue(self.w - 1)
        b.ue(self.h - 1)
        b.u(1, 1)           # frame_mbs_only_flag
        b.u(1, 1)           # direct_8x8_inference_flag
        if self.crop:
            b.u(1, 1)
            for v in self.crop:
                b.ue(v)
        else:
            b.u(1, 0)
        if self.reorder is None:
            b.u(1, 0)       # vui_parameters_present_flag
        else:
            # vui_parameters() (E.1.1) with nothing in it but the bitstream
            # restriction, which is where a decoder learns how far the
            # output order may differ from the decoding order.
            b.u(1, 1)       # vui_parameters_present_flag
            b.u(1, 0)       # aspect_ratio_info_present_flag
            b.u(1, 0)       # overscan_info_present_flag
            b.u(1, 0)       # video_signal_type_present_flag
            b.u(1, 0)       # chroma_loc_info_present_flag
            b.u(1, 0)       # timing_info_present_flag
            b.u(1, 0)       # nal_hrd_parameters_present_flag
            b.u(1, 0)       # vcl_hrd_parameters_present_flag
            b.u(1, 0)       # pic_struct_present_flag
            b.u(1, 1)       # bitstream_restriction_flag
            b.u(1, 1)       # motion_vectors_over_pic_boundaries_flag
            b.ue(0)         # max_bytes_per_pic_denom
            b.ue(0)         # max_bits_per_mb_denom
            b.ue(16)        # log2_max_mv_length_horizontal
            b.ue(16)        # log2_max_mv_length_vertical
            b.ue(self.reorder)      # max_num_reorder_frames
            b.ue(self.max_refs)     # max_dec_frame_buffering
        b.trailing()
        self.out += nal(3, 7, b)
        b = BitWriter()
        b.ue(0)             # pic_parameter_set_id
        b.ue(0)             # seq_parameter_set_id
        b.u(1, 1 if self.cabac else 0)   # entropy_coding_mode_flag
        b.u(1, 0)           # bottom_field_pic_order_in_frame_present_flag
        b.ue(0)             # num_slice_groups_minus1
        b.ue(0)             # num_ref_idx_l0_default_active_minus1
        b.ue(0)             # num_ref_idx_l1_default_active_minus1
        b.u(1, 0)           # weighted_pred_flag
        b.u(2, 0)           # weighted_bipred_idc
        b.se(0)             # pic_init_qp_minus26
        b.se(0)             # pic_init_qs_minus26
        b.se(self.cqo)      # chroma_qp_index_offset
        b.u(1, 1)           # deblocking_filter_control_present_flag
        b.u(1, 0)           # constrained_intra_pred_flag
        b.u(1, 0)           # redundant_pic_cnt_present_flag
        b.trailing()
        self.out += nal(3, 8, b)

    def slice(self, kind, mbs, frame_num, ref_idc=1, idr=False, idr_id=0,
              poc_lsb=0, nref=1, rplm=None, mmco=None, long_term=False,
              qp=26, dbk=(0, 0, 0), first_mb=0, delta_poc=0, cabac_init_idc=0):
        """kind 'I' or 'P'. mbs: list of macroblocks for addresses first_mb..,
        each ('pcm', rng) / ('flat', rng) / ('i4',) / ('p', ref_idx, mvdx, mvdy) /
        ('skip',). 'flat' is I_PCM with samples 100..107: nearly flat, which
        the deblocking filter changes wherever it is applied, where it
        leaves the full-range noise of 'pcm' alone."""
        b = BitWriter()
        b.ue(first_mb)
        b.ue(7 if kind == "I" else 5)    # slice_type: all slices of the picture alike
        b.ue(0)                          # pic_parameter_set_id
        b.u(self.log2_fn, frame_num)
        if idr:
            b.ue(idr_id)
        if self.poc_type == 0:
            b.u(self.log2_poc, poc_lsb)
        if self.poc_type == 1:
            b.se(delta_poc)              # delta_pic_order_cnt[0]
        if kind == "P":
            if nref != 1:
                b.u(1, 1)                # num_ref_idx_active_override_flag
                b.ue(nref - 1)
            else:
                b.u(1, 0)
            if rplm:
                b.u(1, 1)
                for idc, v in rplm:
                    b.ue(idc)
                    b.ue(v)
                b.ue(3)
            else:
                b.u(1, 0)
        if ref_idc:
            if idr:
                b.u(1, 0)                # no_output_of_prior_pics_flag
                b.u(1, 1 if long_term else 0)
            elif mmco:
                b.u(1, 1)
                for op in mmco:
                    b.ue(op[0])
                    for v in op[1:]:
                        b.ue(v)
                b.ue(0)
            else:
                b.u(1, 0)
        if self.cabac and kind == "P":
            b.ue(cabac_init_idc)
        b.se(qp - 26)                    # slice_qp_delta
        b.ue(dbk[0])                     # disable_deblocking_filter_idc
        if dbk[0] != 1:
            b.se(dbk[1])
            b.se(dbk[2])
        if self.cabac:
            self.slice_data_cabac(b, kind, mbs, first_mb, nref, qp, cabac_init_idc)
            self.out += nal(ref_idc, 5 if idr else 1, b)
            return
        skip = 0
        for m in mbs:
            if m[0] == "skip":
                skip += 1
                continue
            if kind == "P":
                b.ue(skip)
                skip = 0
            if m[0] in ("pcm", "flat"):
                b.ue(25 if kind == "I" else 30)
                b.align_zero()
                rng = m[1]
                for i in range(384):
                    b.u(8, rng.next(256) if m[0] == "pcm" else 100 + rng.next(8))
            elif m[0] == "i4":
                b.ue(0 if kind == "I" else 5)   # I_NxN
                for i in range(16):
                    b.u(1, 1)                    # prev_intra4x4_pred_mode_flag
                b.ue(0)                          # intra_chroma_pred_mode: DC
                b.ue(3)                          # coded_block_pattern 0 (Table 9-4)
            elif m[0] == "p":
                _, ref, mx, my = m
                b.ue(0)                          # P_L0_16x16
                if nref > 1:
                    b.te(nref - 1, ref)
                b.se(mx)
                b.se(my)
                b.ue(0)                          # coded_block_pattern 0
            else:
                raise ValueError(m)
        if kind == "P" and skip:
            b.ue(skip)
        b.trailing()
        self.out += nal(ref_idc, 5 if idr else 1, b)


    def slice_b_cabac(self, mbs, frame_num, poc_lsb, spatial, idc, rng, qp=28):
        """A non-reference B slice of the whole picture with CABAC, over the
        three references of `cabac_b_stream`: three entries in list 0 and
        two in list 1, the PPS's weighted_bipred_idc (0, the mean).

        mbs: ("skip",), ("direct",), ("i4",), ("pcm", rng), (mb_type,) for
        Table 7-14's 1..21, or ("b8", (four sub_mb_types)). Reference
        indices and mvds are drawn from `rng`."""
        nref = (3, 2)
        b = BitWriter()
        b.ue(0)                          # first_mb_in_slice
        b.ue(6)                          # slice_type: B, all slices alike
        b.ue(0)                          # pic_parameter_set_id
        b.u(self.log2_fn, frame_num)
        b.u(self.log2_poc, poc_lsb)
        b.u(1, 1 if spatial else 0)      # direct_spatial_mv_pred_flag
        b.u(1, 1)                        # num_ref_idx_active_override_flag
        b.ue(nref[0] - 1)
        b.ue(nref[1] - 1)
        b.u(1, 0)                        # ref_pic_list_modification_flag_l0
        b.u(1, 0)                        # ref_pic_list_modification_flag_l1
        b.ue(idc)                        # cabac_init_idc
        b.se(qp - 26)                    # slice_qp_delta
        b.ue(0)                          # disable_deblocking_filter_idc
        b.se(0)
        b.se(0)
        while len(b.bits) % 8:
            b.bits.append(1)             # cabac_alignment_one_bit
        enc = CabacEncoder(b, qp, idc)
        w = self.w
        done = {}

        # What a neighbour's ctxIdxInc needs, per macroblock: its kind
        # ("skip", "direct", "inter", "i4", "pcm"), and per list per 4x4
        # block in raster order its ref_idx (-1: the list unused, or a
        # direct block, or not decoded yet) and its absolute mvd.
        def info(kind):
            return {"kind": kind, "ref": [[-1] * 16, [-1] * 16],
                    "mvd": [[(0, 0)] * 16, [(0, 0)] * 16]}

        def block(cur, addr, x4, y4):
            """The macroblock and block index of 4x4 block (x4, y4) of the
            macroblock at addr, x4 and y4 from -1 to 3: (info, index) or
            None when it is not available."""
            if x4 < 0:
                if addr % w == 0:
                    return None
                return done[addr - 1], y4 * 4 + 3
            if y4 < 0:
                if addr < w:
                    return None
                return done[addr - w], 12 + x4
            return cur, y4 * 4 + x4

        def ref_inc(cur, addr, x4, y4, lx):
            inc = 0
            for k, (dx, dy) in enumerate(((-1, 0), (0, -1))):
                n = block(cur, addr, x4 + dx, y4 + dy)
                if n and n[0]["kind"] == "inter" and n[0]["ref"][lx][n[1]] > 0:
                    inc += 1 << k
            return inc

        def mvd_sum(cur, addr, x4, y4, lx, c):
            total = 0
            for dx, dy in ((-1, 0), (0, -1)):
                n = block(cur, addr, x4 + dx, y4 + dy)
                if n and n[0]["kind"] == "inter":
                    total += abs(n[0]["mvd"][lx][n[1]][c])
            return total

        def put_ref(cur, x4, y4, w4, h4, lx, v):
            for yy in range(y4, y4 + h4):
                for xx in range(x4, x4 + w4):
                    cur["ref"][lx][yy * 4 + xx] = v

        def put_mvd(cur, x4, y4, w4, h4, lx, d):
            for yy in range(y4, y4 + h4):
                for xx in range(x4, x4 + w4):
                    cur["mvd"][lx][yy * 4 + xx] = d

        def ref_idx(cur, addr, x4, y4, lx):
            v = rng.next(nref[lx])
            inc = ref_inc(cur, addr, x4, y4, lx)
            for j in range(v):
                enc.decision(54 + (inc if j == 0 else (4 if j == 1 else 5)), 1)
            enc.decision(54 + (inc if v == 0 else (4 if v == 1 else 5)), 0)
            return v

        def mvd_value():
            k = rng.next(10)
            if k == 0:
                return rng.next(121) - 60       # the Exp-Golomb suffix
            if k == 1:
                return 0
            return rng.next(17) - 8

        def mvd(cur, addr, x4, y4, lx):
            d = []
            for c, base in ((0, 40), (1, 47)):
                v = mvd_value()
                total = mvd_sum(cur, addr, x4, y4, lx, c)
                inc = 0 if total < 3 else (1 if total <= 32 else 2)
                n = min(abs(v), 9)
                for j in range(n):
                    enc.decision(base + (inc if j == 0 else min(j + 2, 6)), 1)
                if n < 9:
                    enc.decision(base + (inc if n == 0 else min(n + 2, 6)), 0)
                else:
                    rest, k = abs(v) - 9, 3
                    while rest >= (1 << k):
                        enc.bypass(1)
                        rest -= 1 << k
                        k += 1
                    enc.bypass(0)
                    while k:
                        k -= 1
                        enc.bypass((rest >> k) & 1)
                if v:
                    enc.bypass(1 if v < 0 else 0)
                d.append(abs(v))
            return tuple(d)

        def cbp_zero(addr):
            # Four luma bins and one chroma bin, all 0: a neighbour inside
            # this macroblock has its bit clear (condTermFlag 1); one
            # outside is 0 when absent or I_PCM, else 1 (every pattern
            # here is 0, B_Skip's included).
            a = done.get(addr - 1) if addr % w else None
            bb = done.get(addr - w) if addr >= w else None

            def cond(n):
                return 0 if n is None or n["kind"] == "pcm" else 1
            for b8 in range(4):
                ca = 1 if b8 & 1 else cond(a)
                cb = 1 if b8 & 2 else cond(bb)
                enc.decision(73 + ca + 2 * cb, 0)
            enc.decision(77 + sum(wt for n, wt in ((a, 1), (bb, 2))
                                  if n is not None and n["kind"] == "pcm"), 0)

        def bins(ctxs, values):
            for c, v in zip(ctxs, values):
                enc.decision(c, v)

        for addr, m in enumerate(mbs):
            a = done.get(addr - 1) if addr % w else None
            bb = done.get(addr - w) if addr >= w else None
            skip_inc = sum(1 for n in (a, bb) if n is not None and n["kind"] != "skip")
            enc.decision(24 + skip_inc, 1 if m[0] == "skip" else 0)
            if m[0] == "skip":
                done[addr] = info("skip")
                enc.terminate(1 if addr == len(mbs) - 1 else 0)
                continue
            mt_inc = sum(1 for n in (a, bb)
                         if n is not None and n["kind"] not in ("skip", "direct"))
            v = {"direct": 0, "b8": 22, "i4": "intra", "pcm": "intra"}.get(m[0], m[0])
            mb_bins = b_mb_type_bins(v)
            ctxs = [27 + mt_inc, 27 + 3, 27 + (5 if len(mb_bins) > 1 and mb_bins[1] == 0 else 4)]
            ctxs += [27 + 5] * (len(mb_bins) - 3)
            bins(ctxs, mb_bins)
            if m[0] in ("i4", "pcm"):
                cur = info(m[0])
                enc.decision(32, 0 if m[0] == "i4" else 1)
                if m[0] == "pcm":
                    enc.terminate(1)
                    b.align_zero()       # pcm_alignment_zero_bit
                    for _ in range(384):
                        b.u(8, m[1].next(256))
                    enc.start()
                else:
                    for _ in range(16):
                        enc.decision(68, 1)  # prev_intra4x4_pred_mode_flag
                    enc.decision(64, 0)      # intra_chroma_pred_mode: DC
                    cbp_zero(addr)
                done[addr] = cur
                enc.terminate(1 if addr == len(mbs) - 1 else 0)
                continue
            if m[0] == "direct":
                done[addr] = info("direct")
                cbp_zero(addr)
                enc.terminate(1 if addr == len(mbs) - 1 else 0)
                continue
            cur = info("inter")
            # The partitions, each (x4, y4, w4, h4, lists, sub-partitions),
            # a sub-partition (x4, y4, w4, h4). A direct 8x8 has no lists.
            parts = []
            if m[0] == "b8":
                sub = m[1]
                for t in sub:
                    sb = b_sub_bins(t)
                    ctxs = [36, 37, 38 if len(sb) > 1 and sb[1] == 1 else 39] + [39] * 3
                    bins(ctxs, sb)
                for i, t in enumerate(sub):
                    n, u0, u1 = B_SUB_SHAPE[t]
                    x8, y8 = (i & 1) * 2, (i >> 1) * 2
                    sw, sh = (2, 2) if n == 1 else (2, 1) if t in (4, 6, 8) else \
                             (1, 2) if n == 2 else (1, 1)
                    sp = [(x8 + (j % (2 // sw)) * sw, y8 + (j // (2 // sw)) * sh, sw, sh)
                          for j in range(n)] if n else []
                    lists = [lx for lx, u in ((0, u0), (1, u1)) if u]
                    parts.append((x8, y8, 2, 2, lists, sp))
            else:
                shape, p0, p1 = B_MB_PARTS[m[0]]
                geo = {"16x16": [(0, 0, 4, 4)], "16x8": [(0, 0, 4, 2), (0, 2, 4, 2)],
                       "8x16": [(0, 0, 2, 4), (2, 0, 2, 4)]}[shape]
                for (x4, y4, w4, h4), p in zip(geo, (p0, p1)):
                    lists = {"L0": [0], "L1": [1], "Bi": [0, 1]}[p]
                    parts.append((x4, y4, w4, h4, lists, [(x4, y4, w4, h4)]))
            for lx in (0, 1):
                for (x4, y4, w4, h4, lists, _) in parts:
                    if lx in lists:
                        put_ref(cur, x4, y4, w4, h4, lx, ref_idx(cur, addr, x4, y4, lx))
            for lx in (0, 1):
                for (_, _, _, _, lists, sp) in parts:
                    if lx in lists:
                        for (x4, y4, w4, h4) in sp:
                            put_mvd(cur, x4, y4, w4, h4, lx, mvd(cur, addr, x4, y4, lx))
            done[addr] = cur
            cbp_zero(addr)
            enc.terminate(1 if addr == len(mbs) - 1 else 0)
        b.align_zero()                   # the flush wrote rbsp_stop_one_bit
        self.out += nal(0, 1, b)


    def slice_data_cabac(self, b, kind, mbs, first_mb, nref, qp, idc):
        """slice_data() of 7.3.4 with entropy_coding_mode_flag 1, for the
        macroblocks slice() takes. The ctxIdxInc rules are 9.3.3.1.1's, cut
        down to what these macroblocks can be: none has a residual, an
        intra_chroma_pred_mode other than 0 or an mb_qp_delta."""
        while len(b.bits) % 8:
            b.bits.append(1)             # cabac_alignment_one_bit
        enc = CabacEncoder(b, qp, 3 if kind == "I" else idc)
        done = {}                        # address -> the macroblock

        def nb(addr):
            a = done.get(addr - 1) if addr % self.w else None
            return a, done.get(addr - self.w)

        def cbp(m, a, bb):
            # coded_block_pattern 0: four luma bins, then one chroma bin.
            # A neighbour inside this macroblock has its bit clear, so its
            # condTermFlag is 1; one outside is 0 when it is absent or
            # I_PCM, and 1 otherwise (every pattern here is 0).
            def cond(n):
                return 0 if n is None or n[0] == "pcm" else 1
            for b8 in range(4):
                ca = 1 if b8 & 1 else cond(a)
                cb = 1 if b8 & 2 else cond(bb)
                enc.decision(73 + ca + 2 * cb, 0)
            enc.decision(77 + sum(w for n, w in ((a, 1), (bb, 2)) if n is not None and n[0] == "pcm"), 0)

        def pcm(m):
            enc.terminate(1)
            b.align_zero()               # pcm_alignment_zero_bit
            for i in range(384):
                b.u(8, m[1].next(256))
            enc.start()

        def i4(a, bb):
            for i in range(16):
                enc.decision(68, 1)      # prev_intra4x4_pred_mode_flag
            enc.decision(64, 0)          # intra_chroma_pred_mode: DC

        def mvd(base, v, total):
            inc = 0 if total < 3 else (1 if total <= 32 else 2)
            n = min(abs(v), 9)
            for j in range(n):
                enc.decision(base + (inc if j == 0 else min(j + 2, 6)), 1)
            if n < 9:
                enc.decision(base + (inc if n == 0 else min(n + 2, 6)), 0)
            else:
                rest, k = abs(v) - 9, 3
                while rest >= (1 << k):
                    enc.bypass(1)
                    rest -= 1 << k
                    k += 1
                enc.bypass(0)
                while k:
                    k -= 1
                    enc.bypass((rest >> k) & 1)
            if v:
                enc.bypass(1 if v < 0 else 0)

        for i, m in enumerate(mbs):
            addr = first_mb + i
            a, bb = nb(addr)
            if kind == "P":
                inc = sum(1 for n in (a, bb) if n is not None and n[0] != "skip")
                enc.decision(11 + inc, 1 if m[0] == "skip" else 0)
            if m[0] == "skip":
                pass
            elif kind == "I":
                inc = sum(1 for n in (a, bb) if n is not None and n[0] != "i4")
                enc.decision(3 + inc, 0 if m[0] == "i4" else 1)
                if m[0] == "pcm":
                    pcm(m)
                else:
                    i4(a, bb)
                    cbp(m, a, bb)
            elif m[0] == "p":
                _, ref, mx, my = m
                enc.decision(14, 0)      # P_L0_16x16: 0 0 0
                enc.decision(15, 0)
                enc.decision(16, 0)
                if nref > 1:
                    inc = sum(w for n, w in ((a, 1), (bb, 2))
                              if n is not None and n[0] == "p" and n[1] > 0)
                    for j in range(ref):
                        enc.decision(54 + (inc if j == 0 else (4 if j == 1 else 5)), 1)
                    enc.decision(54 + (inc if ref == 0 else (4 if ref == 1 else 5)), 0)
                for c, base in ((2, 40), (3, 47)):
                    total = sum(abs(n[c]) for n in (a, bb) if n is not None and n[0] == "p")
                    mvd(base, m[c], total)
                cbp(m, a, bb)
            else:
                enc.decision(14, 1)      # the intra prefix
                enc.decision(17, 0 if m[0] == "i4" else 1)
                if m[0] == "pcm":
                    pcm(m)
                else:
                    i4(a, bb)
                    cbp(m, a, bb)
            done[addr] = m
            enc.terminate(1 if i == len(mbs) - 1 else 0)   # end_of_slice_flag
        b.align_zero()                   # the flush wrote rbsp_stop_one_bit


def all_mbs(s, f):
    return [f(i) for i in range(s.w * s.h)]


def pcm_stream():
    """I_PCM: a picture of nothing else, then I_PCM beside Intra_4x4, then
    I_PCM inside P slices, at QPs where deblocking across a PCM edge
    filters (qPp is 0 for the I_PCM side)."""
    s = Stream(2, 2, max_refs=1)
    r = Rng(1)
    s.slice("I", all_mbs(s, lambda i: ("pcm", r)), 0, idr=True, qp=30)
    s.slice("I", all_mbs(s, lambda i: ("pcm", r) if i in (0, 3) else ("i4",)), 1, qp=44)
    s.slice("P", [("p", 0, 3, -2), ("pcm", r), ("skip",), ("p", 0, -5, 7)], 2, qp=40)
    s.slice("P", [("pcm", r), ("skip",), ("p", 0, 1, 1), ("pcm", r)], 3, qp=51)
    return bytes(s.out)


def cabac_pcm_stream():
    """craft_pcm's macroblocks coded with CABAC, and more: I_PCM as the
    first, a middle and the last macroblock of a slice, beside Intra_4x4
    and P macroblocks whose contexts look at it, an mvd long enough for the
    Exp-Golomb suffix (40) and for each ctxIdxInc of its first bin, ref_idx
    over three references, and cabac_init_idc 0, 1 and 2."""
    s = Stream(2, 2, max_refs=3, cabac=True)
    r = Rng(11)
    s.slice("I", all_mbs(s, lambda i: ("pcm", r)), 0, idr=True, qp=30)
    s.slice("I", all_mbs(s, lambda i: ("pcm", r) if i in (0, 3) else ("i4",)), 1, qp=44)
    s.slice("P", [("p", 0, 3, -2), ("pcm", r), ("skip",), ("p", 0, -5, 7)], 2, qp=40)
    s.slice("P", [("pcm", r), ("skip",), ("p", 1, 1, 1), ("pcm", r)], 3, qp=51, nref=3,
            cabac_init_idc=1)
    s.slice("P", [("p", 2, -40, 12), ("p", 1, 2, -1), ("p", 0, 9, 30), ("i4",)], 4, qp=35, nref=3,
            cabac_init_idc=2)
    s.slice("P", [("i4",), ("p", 0, 0, 0), ("skip",), ("skip",)], 5, qp=28)
    return bytes(s.out)


def mmco_stream(poc_type):
    """Long-term references, every memory_management_control_operation, list
    modification of both kinds, frame_num wrapping (MaxFrameNum 16), a
    non-reference picture, and the picture order count type given."""
    s = Stream(2, 2, poc_type=poc_type, max_refs=4, log2_fn=4, log2_poc=5,
               chroma_qp_offset=5, poc_cycle=[2, 2])
    r = Rng(7)
    pcm = lambda i: ("pcm", r)  # noqa: E731
    poc = [0]

    def emit(kind, mbs, fn, ref_idc=1, **kw):
        if s.poc_type == 0:
            kw.setdefault("poc_lsb", poc[0] % (1 << s.log2_poc))
        poc[0] += 2
        s.slice(kind, mbs, fn, ref_idc=ref_idc, **kw)
    # 0..3: four distinct reference pictures, all I_PCM.
    emit("I", all_mbs(s, pcm), 0, idr=True)
    emit("I", all_mbs(s, pcm), 1)
    emit("I", all_mbs(s, pcm), 2)
    # MaxLongTermFrameIdx = 1, then frame 0 (picNum 3 - 2 - 1 = 0) long-term 0.
    emit("I", all_mbs(s, pcm), 3, mmco=[(4, 2), (3, 2, 0)])
    # 4: default list [f3, f2, f1, L0]; the sliding window then drops f1.
    emit("P", [("p", 0, 1, 2), ("p", 1, -3, 0), ("p", 2, 0, 5), ("p", 3, 2, -2)], 4, nref=4)
    # 5: long-term 0 first, then f2 (picNum 5 - 3 = 2); f3 unmarked by
    # operation 1 (5 - 1 - 1 = 3); the current picture becomes long-term 1.
    emit("P", [("p", 0, 0, 0), ("p", 1, 6, 1), ("p", 2, -1, -1), ("p", 3, 1, 3)], 5, nref=4,
         rplm=[(2, 0), (0, 2)], mmco=[(1, 1), (6, 1)])
    # 6: idc 1 wrapping round MaxPicNum: 6 + 14 = 20 - 16 = 4, then f2, then
    # long-term 1; operation 2 drops long-term 0 afterwards.
    emit("P", [("p", 3, 2, 2), ("p", 2, 0, -4), ("p", 1, 1, 1), ("p", 0, -2, 0)], 6, nref=4,
         rplm=[(1, 13), (0, 1), (2, 1)], mmco=[(2, 0)])
    # 7: a non-reference picture between references.
    emit("P", [("p", 0, 1, 1), ("skip",), ("p", 1, 0, 2), ("p", 2, -1, 0)], 7, ref_idc=0, nref=3)
    # 7..17: references with the sliding window, frame_num wrapping at 16.
    fn = 7
    for k in range(10):
        mbs = [("p", (k + i) % 3, (k * 3 + i) % 7 - 3, (k + 2 * i) % 5 - 2) for i in range(4)]
        if k == 4:
            mbs[1] = ("pcm", r)
        emit("P", mbs, fn % 16, nref=3)
        fn += 1
    # Operation 4 to 0 drops every long-term reference; then operation 5.
    emit("P", [("p", 0, 1, 0), ("p", 1, 0, 1), ("skip",), ("p", 2, 2, 2)], fn % 16, nref=3,
         mmco=[(4, 0)])
    fn += 1
    emit("P", [("p", 0, 0, 0), ("p", 1, 1, 1), ("p", 2, 2, 2), ("p", 0, 3, 3)], fn % 16, nref=3,
         mmco=[(5,)])
    # After operation 5 the picture counts as frame_num 0 and POC 0.
    poc[0] = 2
    emit("P", [("p", 0, -1, 0), ("p", 0, 0, -1), ("skip",), ("p", 0, 1, 1)], 1, nref=1)
    emit("P", [("p", 1, 2, 0), ("p", 0, 0, 2), ("p", 1, -2, 1), ("p", 0, 1, -1)], 2, nref=2)
    return bytes(s.out)


def dbk2_stream():
    """Two slices per picture with disable_deblocking_filter_idc 2: edges
    inside each slice are filtered, the edge between them is not."""
    s = Stream(3, 2, max_refs=1, crop=(0, 2, 1, 3))
    r = Rng(3)
    for pic in range(3):
        kind = "I" if pic == 0 else "P"
        for first, n in ((0, 4), (4, 2)):
            if kind == "I":
                mbs = [("pcm", r) if (first + i) % 2 else ("i4",) for i in range(n)]
            else:
                mbs = [("p", 0, (pic * 5 + i) % 9 - 4, (pic + i) % 5 - 2) for i in range(n)]
            s.slice(kind, mbs, pic, idr=(pic == 0), qp=38 + pic, first_mb=first,
                    dbk=(2, 2 * pic - 2, 1))
    return bytes(s.out)


def dup_list_stream():
    """A reference list that names one picture twice, which only list
    modification can make: with one reference, [A, A]; with two, [A, B, A].
    Neighbouring macroblocks then predict from the same picture with the
    same vector through different ref_idx values, and the deblocking
    filter's boundary strength is 0 between them (8.7.2.1 asks whether the
    reference *pictures* differ), where a decoder comparing ref_idx would
    filter with strength 1. The pictures are nearly flat I_PCM, so that
    filtering shows; the second P picture also sets A beside B, two
    pictures with the same samples, where the strength is 1."""
    s = Stream(2, 2, max_refs=2, log2_fn=4)
    r = Rng(11)
    s.slice("I", all_mbs(s, lambda i: ("flat", r)), 0, idr=True)
    # frame_num 1: A is picNum 0. Initial list [A, -]. Operation 0 with
    # abs_diff_pic_num_minus1 0 names picNum 1 - 1 = 0, A, at index 0; the
    # same with 15 subtracts MaxPicNum, which wraps to A again, at index 1.
    s.slice("P", [("p", 0, 0, 0), ("p", 1, 0, 0), ("p", 1, 0, 0), ("p", 0, 0, 0)], 1,
            nref=2, rplm=[(0, 0), (0, 15)], qp=40)
    # frame_num 2: B (the picture above) is picNum 1, A is picNum 0.
    # Initial list [B, A, -]; A to index 0 (2 - 2), B to index 1 (0 + 1),
    # A again to index 2 (1 - 1): [A, B, A].
    s.slice("P", [("p", 0, 0, 0), ("p", 2, 0, 0), ("p", 1, 0, 0), ("p", 2, 0, 0)], 2,
            nref=3, rplm=[(0, 1), (1, 0), (0, 0)], qp=40)
    return bytes(s.out)


def reorder_stream():
    """P pictures whose output order is not their decoding order: picture
    order count type 0 with the counts 0, 8, 4, 2, 6, 16, 12, 10, 14, 24...
    — a pyramid without B slices, which Baseline allows. Two pictures at
    most precede a picture in decoding order and follow it in output
    order, and the VUI says so (max_num_reorder_frames 2). The pictures at
    counts 2, 6, 10... are not references; the others predict from the
    two before them."""
    s = Stream(2, 2, poc_type=0, max_refs=3, log2_fn=4, log2_poc=6, reorder=2)
    r = Rng(5)
    s.slice("I", all_mbs(s, lambda i: ("pcm", r)), 0, idr=True, poc_lsb=0)
    fn = 1
    k = 0
    refs = 1                 # reference pictures a list can name, up to 3
    for base in (0, 8, 16):
        for off, is_ref in ((8, 1), (4, 1), (2, 0), (6, 0)):
            mbs = [("p", (k + i) % refs, (k * 5 + i * 3) % 9 - 4, (k + 2 * i) % 7 - 3)
                   for i in range(4)]
            if k % 5 == 3:
                mbs[2] = ("pcm", r)
            s.slice("P", mbs, fn % 16, ref_idc=is_ref, nref=refs,
                    poc_lsb=(base + off) % 64, qp=30 + k)
            fn += is_ref
            refs = min(refs + is_ref, 3)
            k += 1
    return bytes(s.out)


# ---------------------------------------------------------------------------
# Scaling lists: a real stream's slices under rewritten parameter sets
# ---------------------------------------------------------------------------

class Bits:
    """A reader over a string of '0' and '1'."""

    def __init__(self, bits):
        self.bits = bits
        self.pos = 0

    def u(self, n):
        v = int(self.bits[self.pos:self.pos + n], 2) if n else 0
        self.pos += n
        return v

    def ue(self):
        zeros = 0
        while self.bits[self.pos] == "0":
            zeros += 1
            self.pos += 1
        self.pos += 1
        return (1 << zeros) - 1 + self.u(zeros)

    def se(self):
        k = self.ue()
        return (k + 1) // 2 if k % 2 else -(k // 2)


def ue_bits(v):
    b = bin(v + 1)[2:]
    return "0" * (len(b) - 1) + b


def se_bits(v):
    return ue_bits(2 * v - 1 if v > 0 else -2 * v)


def split_nals(data):
    """The NAL units of an Annex B stream, header byte first, with the
    emulation prevention bytes still in."""
    out = []
    i = 0
    start = None
    while i + 3 <= len(data):
        if data[i:i + 3] == b"\x00\x00\x01":
            if start is not None:
                out.append(data[start:i].rstrip(b"\x00"))
            start = i + 3
            i += 3
        else:
            i += 1
    out.append(data[start:])
    return out


def rbsp_bits(nal_unit):
    """A NAL unit's RBSP as a bit string, without rbsp_trailing_bits."""
    body = bytearray()
    zeros = 0
    for b in nal_unit[1:]:
        if zeros >= 2 and b == 3:
            zeros = 0
            continue
        body.append(b)
        zeros = zeros + 1 if b == 0 else 0
    bits = "".join(format(b, "08b") for b in body).rstrip("0")
    return bits[:-1]


def nal_of(header, bits):
    bits += "1"
    bits += "0" * (-len(bits) % 8)
    rbsp = bytes(int(bits[i:i + 8], 2) for i in range(0, len(bits), 8))
    return b"\x00\x00\x00\x01" + bytes([header]) + escape(rbsp)


def skip_scaling_lists(r, count):
    for i in range(count):
        if r.u(1):
            last = 8
            nxt = 8
            for _ in range(16 if i < 6 else 64):
                if nxt != 0:
                    nxt = (last + r.se() + 256) % 256
                if nxt != 0:
                    last = nxt


# One list of a scaling matrix, as it is to be written:
#   None            scaling_list_present_flag 0: the fall-back rule
#   "default"       present, and its first delta_scale makes nextScale 0
#   [v, v, ...]     present; when shorter than the list, a delta_scale
#                   that makes nextScale 0 follows, and the rest of the
#                   list repeats the last value
def scaling_matrix_bits(lists):
    out = ""
    for i, lst in enumerate(lists):
        size = 16 if i < 6 else 64
        if lst is None:
            out += "0"
            continue
        out += "1"
        last = 8
        values = [0] if lst == "default" else list(lst) + ([0] if len(lst) < size else [])
        for v in values:
            delta = v - last
            if delta > 127:
                delta -= 256
            if delta < -128:
                delta += 256
            out += se_bits(delta)
            last = v
    return out


def rewrite_sps(nal_unit, lists=None, sps_id=None):
    """A High-profile 4:2:0 SPS with seq_scaling_matrix replaced (`lists`:
    eight entries, or None for seq_scaling_matrix_present_flag 0) and, if
    given, another seq_parameter_set_id. Everything else, the VUI
    included, is copied bit for bit."""
    bits = rbsp_bits(nal_unit)
    r = Bits(bits)
    assert r.u(8) >= 100, "the base stream is High profile"
    r.u(16)
    id_at = r.pos
    old_id = r.ue()
    id_end = r.pos
    assert r.ue() == 1, "4:2:0"
    r.ue()
    r.ue()
    r.u(1)
    flag_at = r.pos
    if r.u(1):
        skip_scaling_lists(r, 8)
    matrix = "0" if lists is None else "1" + scaling_matrix_bits(lists)
    new_id = old_id if sps_id is None else sps_id
    return nal_of(nal_unit[0], bits[:id_at] + ue_bits(new_id) + bits[id_end:flag_at]
                  + matrix + bits[r.pos:])


def rewrite_pps(nal_unit, lists=None, sps_id=None):
    """A PPS with pic_scaling_matrix replaced (`lists`: six entries and
    two more when transform_8x8_mode_flag is 1, or None for
    pic_scaling_matrix_present_flag 0) and, if given, another
    seq_parameter_set_id."""
    bits = rbsp_bits(nal_unit)
    r = Bits(bits)
    r.ue()
    id_at = r.pos
    old_id = r.ue()
    id_end = r.pos
    r.u(2)
    assert r.ue() == 0, "one slice group"
    r.ue()
    r.ue()
    r.u(3)
    r.se()
    r.se()
    r.se()
    r.u(3)
    assert r.pos < len(bits), "the base stream's PPS has transform_8x8_mode_flag"
    t8 = r.u(1)
    flag_at = r.pos
    if r.u(1):
        skip_scaling_lists(r, 6 + 2 * t8)
    if lists is not None:
        assert len(lists) == 6 + 2 * t8
    matrix = "0" if lists is None else "1" + scaling_matrix_bits(lists)
    new_id = old_id if sps_id is None else sps_id
    return nal_of(nal_unit[0], bits[:id_at] + ue_bits(new_id) + bits[id_end:flag_at]
                  + matrix + bits[r.pos:])


def scl_base():
    """The SPS, the PPS and the first three slices -- an IDR picture and
    two P pictures -- of the committed `cqm_p_64x48`."""
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                        "..", "testdata", "ip", "h264", "cqm_p_64x48.264")
    with open(path, "rb") as f:
        nals = split_nals(f.read())
    sps = [n for n in nals if n[0] & 31 == 7]
    pps = [n for n in nals if n[0] & 31 == 8]
    slices = [n for n in nals if n[0] & 31 in (1, 5)]
    assert len(sps) == 1 and len(pps) == 1 and len(slices) + 2 == len(nals)
    return sps[0], pps[0], b"".join(b"\x00\x00\x00\x01" + n for n in slices[:3])


def scl_ramp(n, lo, num, den, wobble):
    """A list of n weights rising from lo by num/den an entry, with a
    ripple, so that every entry of every list is told from its neighbours
    and from the default lists. Kept between 6 and 48, about the range of
    Tables 7-3 and 7-4, so that the encoder's levels still scale to
    values 8.5.12.1 allows."""
    return [min(48, max(6, lo + (j * num) // den + wobble * (j % 3 - 1))) for j in range(n)]


def scl_stream():
    """Four copies of the base stream's three pictures, each an IDR period under
    its own parameter sets, which between them use every row of Table 7-2
    and both fall-back rules:

      1  lists in the SPS alone (fall-back rule A)
      2  the same SPS, and lists in the PPS that fall back to it (rule B)
      3  lists in the PPS alone (rule A again, from the PPS)
      4  no lists at all: Flat_4x4_16 and Flat_8x8_16 after three periods
         of something else
    """
    sps, pps, slices = scl_base()
    sps_lists = [
        scl_ramp(16, 9, 2, 1, 1),           # 0  Intra Y: explicit
        None,                               # 1  Intra Cb: list 0
        "default",                          # 2  Intra Cr: Default_4x4_Intra
        None,                               # 3  Inter Y: Default_4x4_Inter
        scl_ramp(5, 12, 3, 1, 0),           # 4  Inter Cb: five, then repeated
        None,                               # 5  Inter Cr: list 4
        scl_ramp(64, 8, 1, 2, 1),           # 6  8x8 Intra: explicit
        None,                               # 7  8x8 Inter: Default_8x8_Inter
    ]
    pps_b = [
        None,                               # 0  the SPS's list 0
        scl_ramp(16, 10, 3, 2, 2),          # 1  explicit
        None,                               # 2  list 1
        "default",                          # 3  Default_4x4_Inter
        None,                               # 4  list 3, so that default
        scl_ramp(16, 30, -1, 1, 1),         # 5  explicit, falling
        None,                               # 6  the SPS's list 6
        scl_ramp(9, 9, 2, 1, 0),            # 7  nine, then repeated
    ]
    pps_a = [
        None,                               # 0  Default_4x4_Intra
        None,                               # 1  list 0
        scl_ramp(16, 9, 2, 1, 2),           # 2  explicit
        scl_ramp(16, 12, 1, 1, 1),          # 3  explicit
        "default",                          # 4  Default_4x4_Inter
        None,                               # 5  list 4
        "default",                          # 6  Default_8x8_Intra
        None,                               # 7  Default_8x8_Inter
    ]
    out = b""
    for s_lists, p_lists in ((sps_lists, None), (sps_lists, pps_b), (None, pps_a), (None, None)):
        out += rewrite_sps(sps, s_lists) + rewrite_pps(pps, p_lists) + slices
    return out


def scl_far_stream():
    """The base stream's pictures under seq_parameter_set_id 5 with scaling
    lists in the SPS: a matrix in a parameter set whose id is past the
    ones `h264_parse` keeps lists for."""
    sps, pps, slices = scl_base()
    lists = [scl_ramp(16, 8, 2, 1, 1)] + [None] * 7
    return rewrite_sps(sps, lists, sps_id=5) + rewrite_pps(pps, None, sps_id=5) + slices


# ---------------------------------------------------------------------------
# B slices: the syntax libx264 never writes
# ---------------------------------------------------------------------------

# Table 7-18: sub_mb_type -> (NumSubMbPart, uses list 0, uses list 1).
B_SUB_SHAPE = [(0, 0, 0), (1, 1, 0), (1, 0, 1), (1, 1, 1), (2, 1, 0), (2, 1, 0),
               (2, 0, 1), (2, 0, 1), (2, 1, 1), (2, 1, 1), (4, 1, 0), (4, 0, 1),
               (4, 1, 1)]


def b_syntax_stream():
    """Three reference pictures of I_PCM noise (picture order counts 0, 8
    and 16), then four non-reference B pictures between them whose slices
    use what libx264 never writes:

      * sub_mb_type 4 to 12, B sub-macroblocks of 8x4, 4x8 and 4x4, on
        either list and both, beside types 0 to 3;
      * pred_weight_table() in a B slice (weighted_bipred_idc 1): weights
        for both lists, luma and chroma, some entries left to the default,
        one weight negative;
      * num_ref_idx_l1_active_minus1 = 1 and ref_idx_l1 = 1, with three
        entries in list 0 (ref_idx as ue(v) on one list and as one
        inverted bit on the other, 9.1's te(v));
      * ref_pic_list_modification of list 1, alone and with list 0's;
      * each direct mode, in B_Direct_16x16, B_Skip and sub_mb_type 0.

    No macroblock has a residual, as everywhere in this file."""
    w, h = 4, 3
    log2_fn, log2_poc = 4, 6
    out = bytearray()
    b = BitWriter()
    b.u(8, 77)          # profile_idc: Main
    b.u(8, 0x40)        # constraint_set1_flag
    b.u(8, 30)          # level 3.0
    b.ue(0)             # seq_parameter_set_id
    b.ue(log2_fn - 4)
    b.ue(0)             # pic_order_cnt_type
    b.ue(log2_poc - 4)
    b.ue(3)             # max_num_ref_frames
    b.u(1, 0)           # gaps_in_frame_num_value_allowed_flag
    b.ue(w - 1)
    b.ue(h - 1)
    b.u(1, 1)           # frame_mbs_only_flag
    b.u(1, 1)           # direct_8x8_inference_flag
    b.u(1, 0)           # frame_cropping_flag
    b.u(1, 1)           # vui_parameters_present_flag
    for _ in range(8):
        b.u(1, 0)       # aspect ratio .. pic_struct: none present
    b.u(1, 1)           # bitstream_restriction_flag
    b.u(1, 1)           # motion_vectors_over_pic_boundaries_flag
    b.ue(0)             # max_bytes_per_pic_denom
    b.ue(0)             # max_bits_per_mb_denom
    b.ue(16)            # log2_max_mv_length_horizontal
    b.ue(16)            # log2_max_mv_length_vertical
    b.ue(2)             # max_num_reorder_frames
    b.ue(3)             # max_dec_frame_buffering
    b.trailing()
    out += nal(3, 7, b)
    b = BitWriter()
    b.ue(0)             # pic_parameter_set_id
    b.ue(0)             # seq_parameter_set_id
    b.u(1, 0)           # entropy_coding_mode_flag
    b.u(1, 0)           # bottom_field_pic_order_in_frame_present_flag
    b.ue(0)             # num_slice_groups_minus1
    b.ue(0)             # num_ref_idx_l0_default_active_minus1
    b.ue(0)             # num_ref_idx_l1_default_active_minus1
    b.u(1, 0)           # weighted_pred_flag
    b.u(2, 1)           # weighted_bipred_idc: explicit
    b.se(0)             # pic_init_qp_minus26
    b.se(0)             # pic_init_qs_minus26
    b.se(0)             # chroma_qp_index_offset
    b.u(1, 1)           # deblocking_filter_control_present_flag
    b.u(1, 0)           # constrained_intra_pred_flag
    b.u(1, 0)           # redundant_pic_cnt_present_flag
    b.trailing()
    out += nal(3, 8, b)

    rng = Rng(0xB51CE)

    def reference(idx):
        """Picture idx of the three references: I_PCM in an I slice (the
        first, an IDR picture) or in a P slice."""
        b = BitWriter()
        b.ue(0)                         # first_mb_in_slice
        b.ue(7 if idx == 0 else 5)      # slice_type
        b.ue(0)                         # pic_parameter_set_id
        b.u(log2_fn, idx)               # frame_num
        if idx == 0:
            b.ue(0)                     # idr_pic_id
        b.u(log2_poc, 8 * idx)          # pic_order_cnt_lsb
        if idx != 0:
            b.u(1, 0)                   # num_ref_idx_active_override_flag
            b.u(1, 0)                   # ref_pic_list_modification_flag_l0
            b.u(1, 0)                   # adaptive_ref_pic_marking_mode_flag
        else:
            b.u(1, 0)                   # no_output_of_prior_pics_flag
            b.u(1, 0)                   # long_term_reference_flag
        b.se(0)                         # slice_qp_delta
        b.ue(0)                         # disable_deblocking_filter_idc
        b.se(0)
        b.se(0)
        for _ in range(w * h):
            if idx != 0:
                b.ue(0)                 # mb_skip_run
            b.ue(25 if idx == 0 else 30)    # I_PCM
            b.align_zero()
            # Smooth enough that a weight or a vector shows as more than
            # noise: a level a macroblock, plus a little.
            base = 40 + rng.next(150)
            for _ in range(384):
                b.u(8, base + rng.next(24))
        b.trailing()
        return nal(3, 5 if idx == 0 else 1, b)

    def mvd(b):
        b.se(rng.next(25) - 12)
        b.se(rng.next(25) - 12)

    def b_picture(poc, spatial, rplm0, rplm1, kinds):
        b = BitWriter()
        b.ue(0)                         # first_mb_in_slice
        b.ue(6)                         # slice_type: B
        b.ue(0)                         # pic_parameter_set_id
        b.u(log2_fn, 3)                 # frame_num
        b.u(log2_poc, poc)              # pic_order_cnt_lsb
        b.u(1, 1 if spatial else 0)     # direct_spatial_mv_pred_flag
        b.u(1, 1)                       # num_ref_idx_active_override_flag
        b.ue(2)                         # num_ref_idx_l0_active_minus1
        b.ue(1)                         # num_ref_idx_l1_active_minus1
        for ops in (rplm0, rplm1):
            if ops:
                b.u(1, 1)               # ref_pic_list_modification_flag_lX
                for idc, v in ops:
                    b.ue(idc)
                    b.ue(v)
                b.ue(3)
            else:
                b.u(1, 0)
        # pred_weight_table(), 7.3.3.2
        b.ue(5)                         # luma_log2_weight_denom
        b.ue(4)                         # chroma_log2_weight_denom
        for n in (3, 2):
            for i in range(n):
                if rng.next(4):
                    b.u(1, 1)           # luma_weight_lX_flag
                    b.se(-9 if rng.next(8) == 0 else 20 + rng.next(26))
                    b.se(rng.next(21) - 10)
                else:
                    b.u(1, 0)
                if rng.next(3):
                    b.u(1, 1)           # chroma_weight_lX_flag
                    for _ in range(2):
                        b.se(10 + rng.next(13))
                        b.se(rng.next(13) - 6)
                else:
                    b.u(1, 0)
        b.se(0)                         # slice_qp_delta
        b.ue(0)                         # disable_deblocking_filter_idc
        b.se(0)
        b.se(0)
        skip = 0
        for kind in kinds:
            if kind == "skip":
                skip += 1
                continue
            b.ue(skip)                  # mb_skip_run
            skip = 0
            if kind == "direct":
                b.ue(0)                 # B_Direct_16x16
            elif kind == "bi":
                b.ue(3)                 # B_Bi_16x16
                b.ue(rng.next(3))       # ref_idx_l0, te(v) with range 2
                b.te(1, rng.next(2))    # ref_idx_l1, te(v) with range 1
                mvd(b)
                mvd(b)
            else:
                b.ue(22)                # B_8x8
                for t in kind:
                    b.ue(t)             # sub_mb_type
                for lx in (0, 1):
                    for t in kind:
                        if B_SUB_SHAPE[t][1 + lx]:
                            if lx == 0:
                                b.ue(rng.next(3))
                            else:
                                b.te(1, rng.next(2))
                for lx in (0, 1):
                    for t in kind:
                        if B_SUB_SHAPE[t][1 + lx]:
                            for _ in range(B_SUB_SHAPE[t][0]):
                                mvd(b)
            b.ue(0)                     # coded_block_pattern 0 (Table 9-4, inter)
        if skip:
            b.ue(skip)
        b.trailing()
        return nal(0, 1, b)

    for idx in range(3):
        out += reference(idx)
    # Every sub_mb_type from 0 to 12 several times over, in each picture.
    subs = [(4, 5, 6, 7), (8, 9, 10, 11), (12, 0, 1, 2), (3, 12, 11, 10),
            (9, 8, 7, 6), (5, 4, 0, 12), (10, 4, 8, 3), (11, 6, 9, 0)]
    kinds = subs[:3] + ["bi", "skip", "direct"] + subs[3:8] + ["skip"]
    kinds2 = ["direct", "bi"] + subs[4:8] + ["skip", "skip"] + subs[:4]
    # modification_of_pic_nums_idc 0 with abs_diff_pic_num_minus1 1 names
    # the picture two before in decoding order: frame_num 1, the middle one.
    # In rising picture order, so that no picture waits behind more than
    # the two the VUI allows.
    out += b_picture(2, True, None, None, kinds)
    out += b_picture(4, False, None, [(0, 1)], kinds2)
    out += b_picture(12, False, [(0, 1)], [(0, 0), (0, 0)], kinds)
    out += b_picture(14, True, [(0, 2)], [(0, 2)], kinds2)
    return bytes(out)


# Table 9-37 (b): the bins of a B slice's mb_type 0..22, and of the
# prefix of an intra one ("intra").
def b_mb_type_bins(v):
    if v == "intra":
        return [1, 1, 1, 1, 0, 1]
    if v == 0:
        return [0]
    if v <= 2:
        return [1, 0, v - 1]
    if v <= 10:
        return [1, 1, 0] + [(v - 3) >> 2 & 1, (v - 3) >> 1 & 1, (v - 3) & 1]
    if v == 11:
        return [1, 1, 1, 1, 1, 0]
    if v == 22:
        return [1, 1, 1, 1, 1, 1]
    if v <= 19:
        return [1, 1, 1, 0] + [(v - 12) >> 2 & 1, (v - 12) >> 1 & 1, (v - 12) & 1]
    return [1, 1, 1, 1, 0, 0, v - 20]


# Table 9-38: the bins of a B sub_mb_type 0..12.
def b_sub_bins(v):
    if v == 0:
        return [0]
    if v <= 2:
        return [1, 0, v - 1]
    if v <= 6:
        return [1, 1, 0, (v - 3) >> 1 & 1, (v - 3) & 1]
    if v <= 10:
        return [1, 1, 1, 0, (v - 7) >> 1 & 1, (v - 7) & 1]
    return [1, 1, 1, 1, v - 11]


# Table 7-14's mb_type 1..21 as (shape, partition 0's lists, partition 1's),
# shape "16x16", "16x8" or "8x16"; lists "L0", "L1", "Bi".
B_MB_PARTS = {1: ("16x16", "L0", None), 2: ("16x16", "L1", None), 3: ("16x16", "Bi", None)}
for _k, (_a, _b) in enumerate([("L0", "L0"), ("L1", "L1"), ("L0", "L1"), ("L1", "L0"),
                               ("L0", "Bi"), ("L1", "Bi"), ("Bi", "L0"), ("Bi", "L1"),
                               ("Bi", "Bi")]):
    B_MB_PARTS[4 + 2 * _k] = ("16x8", _a, _b)
    B_MB_PARTS[5 + 2 * _k] = ("8x16", _a, _b)


def cabac_b_stream():
    """B slices with CABAC, over what libx264 leaves out of them: every
    sub_mb_type 0 to 12 (B sub-macroblocks of 8x4, 4x8 and 4x4 on either
    list and both, whose mvd contexts look at neighbours inside the
    macroblock), num_ref_idx_l1_active_minus1 1 with ref_idx_l1 1 beside
    three entries in list 0 (the ref_idx contexts of both lists), every
    B mb_type from 0 to 22 among them the 16x8 and 8x16 mixes, Intra_4x4
    and I_PCM macroblocks inside B slices (the intra prefix of Table 9-37
    (b), its suffix at ctxIdx 32), B_Skip runs, mvds long enough for the
    Exp-Golomb suffix, cabac_init_idc 0, 1 and 2, and both direct modes.

    The references are an IDR picture of I_PCM noise and two P pictures,
    one of I_PCM and one of P_L0_16x16 macroblocks with vectors, so that
    temporal direct prediction has a co-located picture that moved. The
    ctxIdxInc of each bin is 9.3.3.1.1's, worked out here per 4x4 block
    of each list, as h264_cabac.v and tools/h264_model.py work it out
    separately; no macroblock has a residual."""
    w, h = 4, 3
    s = Stream(w, h, poc_type=0, max_refs=3, cabac=True, reorder=2)
    r = Rng(0xCAB0B)
    s.slice("I", all_mbs(s, lambda i: ("pcm", r)), 0, idr=True, poc_lsb=0, qp=30)
    s.slice("P", all_mbs(s, lambda i: ("pcm", r)), 1, poc_lsb=16, qp=30)
    s.slice("P", all_mbs(s, lambda i: ("p", r.next(2), r.next(41) - 20, r.next(21) - 10)),
            2, poc_lsb=32, qp=30, nref=2)
    # Each picture's macroblocks: ("skip",), ("direct",), ("i4",),
    # ("pcm", rng), (mb_type 1..21,), or ("b8", (sub types)).
    subs = [(4, 5, 6, 7), (8, 9, 10, 11), (12, 0, 1, 2), (3, 12, 11, 10),
            (9, 8, 7, 6), (5, 4, 0, 12), (10, 4, 8, 3), (11, 6, 9, 0)]
    pics = [
        (4, True, 0, [("b8", subs[0]), (3,), ("skip",), ("b8", subs[1]),
                      ("direct",), (12,), ("b8", subs[2]), ("i4",),
                      (1,), ("skip",), ("skip",), ("b8", subs[3])]),
        (8, False, 1, [(5,), ("b8", subs[4]), (21,), ("pcm", r),
                       ("b8", subs[5]), ("direct",), (2,), ("b8", subs[6]),
                       ("skip",), (13,), ("b8", subs[7]), (16,)]),
        (20, True, 2, [(4,), (6,), (7,), (8,), (9,), (10,), (11,),
                       (14,), (15,), (17,), (18,), (19,)]),
        (24, False, 0, [(20,), ("skip",), ("b8", subs[3]), ("i4",),
                        ("direct",), ("b8", subs[0]), ("skip",), (18,),
                        ("b8", subs[1]), ("pcm", r), ("direct",), ("skip",)]),
    ]
    for poc, spatial, idc, mbs in pics:
        s.slice_b_cabac(mbs, 3, poc, spatial, idc, r)
    return bytes(s.out)


def b_direct_stream(temporal=False):
    """What the B streams of the corpus leave unseparated, over I_PCM
    references, with weighted_bipred_idc 0 (the plain mean):

      * a **reference B picture as RefPicList1[0]** of a later B picture
        with spatial direct prediction, its macroblocks predicted from
        list 1 alone with vectors of a quarter sample or none, or from
        list 0 with larger ones: colZeroFlag (8.4.1.2.2) has to come
        from the co-located block's list 1 where it has no list 0;
      * a B picture **after every reference in output order**, so that
        the two initial lists are equal and list 1's first two entries
        change places (8.2.4.2.3), with two entries active in list 0:
        refIdxL0 1 and refIdxL1 0 are then one picture, and macroblocks
        predicted from it through one list lie beside macroblocks
        predicted from it through the other with the same vector, where
        the boundary strength is 0 only if pictures are compared across
        lists (8.7.2.1). Its QP is 36 so that a strength of 1 there
        would move samples.

    Decoding order, by picture order count: 0 (IDR), 16 (P), 8 (B, a
    reference), 4 (B), 20 (B). No macroblock has a residual.

    With `temporal` (`craft_b_temporal`) the picture of order count 4 has
    temporal direct prediction instead, over three entries of list 0, so
    that its direct blocks take their vectors from the reference B
    picture's: where that one's block is from list 1 alone, mvCol and the
    picture it refers to are list 1's (8.4.1.2.1). The stream is
    otherwise the same, and `craft_b_direct`'s bytes do not change."""
    w, h = 4, 3
    log2_fn, log2_poc = 4, 6
    out = bytearray()
    b = BitWriter()
    b.u(8, 77)          # profile_idc: Main
    b.u(8, 0x40)        # constraint_set1_flag
    b.u(8, 30)          # level 3.0
    b.ue(0)             # seq_parameter_set_id
    b.ue(log2_fn - 4)
    b.ue(0)             # pic_order_cnt_type
    b.ue(log2_poc - 4)
    b.ue(3)             # max_num_ref_frames
    b.u(1, 0)           # gaps_in_frame_num_value_allowed_flag
    b.ue(w - 1)
    b.ue(h - 1)
    b.u(1, 1)           # frame_mbs_only_flag
    b.u(1, 1)           # direct_8x8_inference_flag
    b.u(1, 0)           # frame_cropping_flag
    b.u(1, 1)           # vui_parameters_present_flag
    for _ in range(8):
        b.u(1, 0)       # aspect ratio .. pic_struct: none present
    b.u(1, 1)           # bitstream_restriction_flag
    b.u(1, 1)           # motion_vectors_over_pic_boundaries_flag
    b.ue(0)             # max_bytes_per_pic_denom
    b.ue(0)             # max_bits_per_mb_denom
    b.ue(16)            # log2_max_mv_length_horizontal
    b.ue(16)            # log2_max_mv_length_vertical
    b.ue(2)             # max_num_reorder_frames
    b.ue(3)             # max_dec_frame_buffering
    b.trailing()
    out += nal(3, 7, b)
    b = BitWriter()
    b.ue(0)             # pic_parameter_set_id
    b.ue(0)             # seq_parameter_set_id
    b.u(1, 0)           # entropy_coding_mode_flag
    b.u(1, 0)           # bottom_field_pic_order_in_frame_present_flag
    b.ue(0)             # num_slice_groups_minus1
    b.ue(0)             # num_ref_idx_l0_default_active_minus1
    b.ue(0)             # num_ref_idx_l1_default_active_minus1
    b.u(1, 0)           # weighted_pred_flag
    b.u(2, 0)           # weighted_bipred_idc: the mean
    b.se(0)             # pic_init_qp_minus26
    b.se(0)             # pic_init_qs_minus26
    b.se(0)             # chroma_qp_index_offset
    b.u(1, 1)           # deblocking_filter_control_present_flag
    b.u(1, 0)           # constrained_intra_pred_flag
    b.u(1, 0)           # redundant_pic_cnt_present_flag
    b.trailing()
    out += nal(3, 8, b)

    rng = Rng(0xD12EC7)

    def reference(idx):
        """The I_PCM picture idx (0 the IDR picture, 1 a P slice's)."""
        b = BitWriter()
        b.ue(0)                         # first_mb_in_slice
        b.ue(7 if idx == 0 else 5)      # slice_type
        b.ue(0)                         # pic_parameter_set_id
        b.u(log2_fn, idx)               # frame_num
        if idx == 0:
            b.ue(0)                     # idr_pic_id
        b.u(log2_poc, 16 * idx)         # pic_order_cnt_lsb
        if idx != 0:
            b.u(1, 0)                   # num_ref_idx_active_override_flag
            b.u(1, 0)                   # ref_pic_list_modification_flag_l0
            b.u(1, 0)                   # adaptive_ref_pic_marking_mode_flag
        else:
            b.u(1, 0)                   # no_output_of_prior_pics_flag
            b.u(1, 0)                   # long_term_reference_flag
        b.se(0)                         # slice_qp_delta
        b.ue(0)                         # disable_deblocking_filter_idc
        b.se(0)
        b.se(0)
        for _ in range(w * h):
            if idx != 0:
                b.ue(0)                 # mb_skip_run
            b.ue(25 if idx == 0 else 30)    # I_PCM
            b.align_zero()
            base = 40 + rng.next(150)
            for _ in range(384):
                b.u(8, base + rng.next(24))
        b.trailing()
        return nal(3, 5 if idx == 0 else 1, b)

    def b_picture(poc, frame_num, ref_idc, n_l0, qp_delta, mbs, spatial=True):
        """mbs: per macroblock "skip", "direct", or (mb_type, ref_idx_l0,
        [mvd of each list the type uses])."""
        b = BitWriter()
        b.ue(0)                         # first_mb_in_slice
        b.ue(6)                         # slice_type: B
        b.ue(0)                         # pic_parameter_set_id
        b.u(log2_fn, frame_num)
        b.u(log2_poc, poc)              # pic_order_cnt_lsb
        b.u(1, 1 if spatial else 0)     # direct_spatial_mv_pred_flag
        if n_l0 == 1:
            b.u(1, 0)                   # num_ref_idx_active_override_flag
        else:
            b.u(1, 1)
            b.ue(n_l0 - 1)              # num_ref_idx_l0_active_minus1
            b.ue(0)                     # num_ref_idx_l1_active_minus1
        b.u(1, 0)                       # ref_pic_list_modification_flag_l0
        b.u(1, 0)                       # ref_pic_list_modification_flag_l1
        if ref_idc:
            b.u(1, 0)                   # adaptive_ref_pic_marking_mode_flag
        b.se(qp_delta)                  # slice_qp_delta
        b.ue(0)                         # disable_deblocking_filter_idc
        b.se(0)
        b.se(0)
        skip = 0
        for mb in mbs:
            if mb == "skip":
                skip += 1
                continue
            b.ue(skip)                  # mb_skip_run
            skip = 0
            if mb == "direct":
                b.ue(0)                 # B_Direct_16x16
            else:
                mb_type, ref0, mvds = mb
                b.ue(mb_type)           # 1 L0, 2 L1, 3 Bi, all 16x16
                if mb_type in (1, 3) and n_l0 > 1:
                    b.te(n_l0 - 1, ref0)    # ref_idx_l0
                for dx, dy in mvds:
                    b.se(dx)
                    b.se(dy)
            b.ue(0)                     # coded_block_pattern 0 (Table 9-4, inter)
        if skip:
            b.ue(skip)
        b.trailing()
        return nal(ref_idc, 1, b)

    def small():
        return (rng.next(3) - 1, rng.next(3) - 1)

    def large():
        return (rng.next(25) - 12, rng.next(25) - 12)

    out += reference(0)
    out += reference(1)
    # Order count 8, kept as a reference: from list 1 alone and nearly
    # still, but for every fourth macroblock, which is from list 0 and
    # moves.
    mbs = [(1, 0, [large()]) if i % 4 == 2 else (2, 0, [small() if i < 2 else (0, 0)])
           for i in range(w * h)]
    out += b_picture(8, 2, 2, 1, 0, mbs)
    # Order count 4: RefPicList1[0] is that B picture. Direct and skipped
    # macroblocks between bi-predicted ones that move.
    mbs = []
    for i in range(w * h):
        if i % 3 == 0:
            mbs.append((3, 0, [large(), large()]))
        else:
            mbs.append("direct" if i % 2 else "skip")
    if temporal:
        out += b_picture(4, 3, 0, 3, 0, mbs, spatial=False)
    else:
        out += b_picture(4, 3, 0, 1, 0, mbs)
    # Order count 20, after every reference: list 0 is 16, 8 and list 1,
    # exchanged, 8. Macroblocks from order count 8 through list 0 and
    # through list 1 in a checkerboard, all with the vector the first one
    # is given.
    mbs = []
    for i in range(w * h):
        first = [(2, -3)] if i == 0 else [(0, 0)]
        if (i % w + i // w) % 2 == 0:
            mbs.append((1, 1, first))
        else:
            mbs.append((2, 0, [(2, -3)] if i == 1 else [(0, 0)]))
    out += b_picture(20, 3, 0, 2, 10, mbs)
    return bytes(out)


def reorder_poc1_stream():
    """pic_order_cnt_type 1 whose output order is not its decoding order.

    The offset_for_ref_frame cycle is [1, 1] (ExpectedDeltaPerPicOrderCntCycle
    2, partial sums 1 and 2) and delta_pic_order_always_zero_flag is 0, so
    each slice carries delta_pic_order_cnt[0]. Four I_PCM reference pictures,
    frame_num 0..3, whose expectedPicOrderCnt from 8.2.1.2 is 0, 1, 2, 3; the
    deltas 0, 3, 0, 3 make the picture order counts 0, 4, 2, 6 — decoded in
    that order but output 0, 2, 4, 6. The third picture (count 2) is decoded
    after the second (count 4) and output before it. frame_num 3 reaches the
    second turn of the cycle, so its count uses picOrderCntCycleCnt 1: it
    exercises the multiply as well as the per-entry partial sum. The VUI says
    two pictures may be held for reorder."""
    s = Stream(2, 2, poc_type=1, max_refs=4, log2_fn=4, poc_cycle=[1, 1],
               reorder=2)
    r = Rng(23)
    pcm = lambda i: ("pcm", r)  # noqa: E731
    s.slice("I", all_mbs(s, pcm), 0, idr=True, delta_poc=0)
    s.slice("I", all_mbs(s, pcm), 1, delta_poc=3)
    s.slice("I", all_mbs(s, pcm), 2, delta_poc=0)
    s.slice("I", all_mbs(s, pcm), 3, delta_poc=3)
    return bytes(s.out)


STREAMS = {
    "craft_poc1_reorder": reorder_poc1_stream,
    "craft_b_direct": b_direct_stream,
    "craft_b_temporal": lambda: b_direct_stream(temporal=True),
    "craft_b_syntax": b_syntax_stream,
    "craft_scl": scl_stream,
    "craft_scl_far": scl_far_stream,
    "craft_pcm": pcm_stream,
    "craft_cabac_pcm": cabac_pcm_stream,
    "craft_cabac_b": cabac_b_stream,
    "craft_dup_list": dup_list_stream,
    "craft_reorder": reorder_stream,
    "craft_mmco_poc0": lambda: mmco_stream(0),
    "craft_mmco_poc1": lambda: mmco_stream(1),
    "craft_mmco_poc2": lambda: mmco_stream(2),
    "craft_dbk2_crop": dbk2_stream,
}


def main(argv):
    if len(argv) != 3 or argv[1] not in STREAMS:
        sys.stderr.write(__doc__)
        return 2
    with open(argv[2], "wb") as f:
        f.write(STREAMS[argv[1]]())
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
