#!/usr/bin/env bash
#
# Regenerates the committed H.264 model dumps, testdata/ip/h264_*.txt, from
# the committed streams in testdata/ip/h264/. tests/h264_model.rs runs the
# same commands into a scratch directory and requires identical files, so a
# change to the model that changes a dump fails until this is re-run.
#
# Usage: tools/h264_dumps.sh [outdir]

set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-testdata/ip}

dump() {
    # dump STREAM FRAMES DESCRIPTION
    python3 tools/h264_model.py dump "testdata/ip/h264/$1.264" "$out" --frames "$2" --desc "$3"
}

# The list is also in tests/h264_model.rs (DUMPS); keep the two in step.
dump intra_32x32_qp26 1 "one IDR picture of 2x2 macroblocks, all Intra_4x4, QP 23"
dump intra_48x32_qp12 1 "one IDR picture of 3x2 macroblocks, Intra_4x4 and Intra_16x16, QP 12"
dump p_32x32_dump     3 "an IDR and two P pictures of 2x2 macroblocks, rotating: P_8x8 sub-partitions, two references"
dump craft_pcm        4 "2x2 macroblocks: an all-I_PCM IDR, I_PCM beside Intra_4x4, I_PCM inside two P pictures"
dump i8_48x32_modes   3 "three IDR pictures of 3x2 macroblocks, High profile: Intra_8x8 with every prediction mode, beside Intra_4x4"
dump high8_cip_48x32  4 "an IDR and three P pictures of 3x2 macroblocks, High profile: the 8x8 transform in inter macroblocks, Intra_8x8 under constrained_intra_pred"
dump cqm_p_64x48      2 "an IDR and a P picture of 4x3 macroblocks, High profile, CABAC: scaling matrices (the default lists, sent in the PPS) over Intra_16x16, Intra_8x8 and inter macroblocks; weighted prediction"

# The token dump alone, for h264_parse's CABAC: the recon and inter files of
# these are not committed. tests/ip_h264_parse.rs has the same list (TOKENS)
# and requires each file to be what the model writes.
tokens() {
    # tokens STREAM FRAMES DESCRIPTION
    local tmp
    tmp=$(mktemp -d)
    python3 tools/h264_model.py dump "testdata/ip/h264/$1.264" "$tmp" --frames "$2" --desc "$3"
    cp "$tmp/h264_tokens_$1.txt" "$out/"
    rm -rf "$tmp"
}

tokens cabac_i_qp1        1 "CABAC: one IDR picture of 3x2 macroblocks at QP 1, levels to the Exp-Golomb escape"
tokens cabac_p_64x48      3 "CABAC: an IDR and two P pictures, every partition shape, three references"
tokens cabac_aq_64x48     2 "CABAC: an IDR and a P picture with mb_qp_delta, Intra_16x16"
tokens cabac_idc1_64x48   2 "CABAC: cabac_init_idc 1"
tokens cabac_idc2_64x48   2 "CABAC: cabac_init_idc 2"
tokens cabac_slices_64x48 2 "CABAC: three slices a picture"
tokens cabac_wide_272x32  2 "CABAC: 17 macroblocks across, an IDR and a P picture"
tokens high_p8x8_64x48    2 "CABAC: the 8x8 transform in intra and inter macroblocks"
tokens i8_cabac_128x96    1 "CABAC: one IDR picture of 8x6 macroblocks, Intra_8x8"
tokens craft_cabac_pcm    6 "CABAC: I_PCM alone, beside Intra_4x4 and in P slices; cabac_init_idc 0, 1, 2"
