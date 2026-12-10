#!/bin/sh
# Makes the JPEG decoder's corpus: images written by two encoders that
# are black boxes here -- ffmpeg's mjpeg encoder and libjpeg-turbo's
# cjpeg -- and, beside each image this decoder takes, ffmpeg's decode of
# it as raw planes in the decoder's own pixel format (`NAME.yuv`), which
# `tests/ip_jpeg_dec.rs` compares with. `corpus.txt` lists every file and
# what it is for; this script writes the files it lists.
#
# Run from anywhere: sh testdata/ip/jpeg/make.sh. Needs ffmpeg and
# cjpeg. The pictures are testsrc2 with noise, so every block has detail
# at every frequency. -bitexact keeps ffmpeg's version string out of the
# files, so another ffmpeg writes the same bytes as long as its encoder
# does.
set -eu
cd "$(dirname "$0")"
FF="ffmpeg -v error -y -nostdin"
BX="-fflags +bitexact -flags:v +bitexact -threads 1"
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT

# src NAME W H [FRAMES]: a source picture as PPM (and PGM).
# testsrc2 makes even sizes only, so an odd one is cropped from the next
# even size up.
src() {
    $FF -f lavfi -i "testsrc2=size=$((($2 + 1) / 2 * 2))x$((($3 + 1) / 2 * 2)):rate=25" \
        -vf "noise=alls=24:allf=t+u,format=rgb24,crop=$2:$3:0:0" -frames:v "${4:-1}" -update 1 "$T/$1.ppm"
    $FF -i "$T/$1.ppm" -pix_fmt gray "$T/$1.pgm"
}

# ref NAME.jpg: ffmpeg's decode, raw, in the decoder's own format.
ref() {
    $FF -i "$1" -f rawvideo "${1%.*}.yuv"
}

# ffmpeg's encoder: ff NAME W H PIXFMT QSCALE [extra options]
ff() {
    n=$1 w=$2 h=$3 pf=$4 q=$5
    shift 5
    src "$n" "$w" "$h"
    $FF -i "$T/$n.ppm" $BX -c:v mjpeg -pix_fmt "$pf" -qmin 1 -q:v "$q" "$@" "$n.jpg"
    ref "$n.jpg"
}

ff ff420_48x32_q3   48 32 yuvj420p 3
ff ff420_37x21_q5   37 21 yuvj420p 5
ff ff422_48x32_q2   48 32 yuvj422p 2
ff ff444_32x24_q4   32 24 yuvj444p 4
ff ff444_48x32_q4   48 32 yuvj444p 4
ff ff420_64x48_q1   64 48 yuvj420p 1
ff ff420_48x32_q31  48 32 yuvj420p 31
ff ff420_48x32_annexk 48 32 yuvj420p 4 -huffman default

# Motion JPEG: four frames of a moving picture, concatenated, and
# ffmpeg's decode of all four in order.
$FF -f lavfi -i "testsrc2=size=48x32:rate=25" -vf "noise=alls=24:allf=t+u" \
    -frames:v 4 $BX -c:v mjpeg -pix_fmt yuvj420p -q:v 4 -f mjpeg ffmjpeg_48x32_4f.mjpeg
$FF -f mjpeg -i ffmjpeg_48x32_4f.mjpeg -f rawvideo ffmjpeg_48x32_4f.yuv

# libjpeg-turbo's encoder: cj NAME W H [cjpeg options]
cj() {
    n=$1 w=$2 h=$3
    shift 3
    src "$n" "$w" "$h"
    case "$*" in
        *-grayscale*) in="$T/$n.pgm" ;;
        *) in="$T/$n.ppm" ;;
    esac
    cjpeg "$@" -outfile "$n.jpg" "$in"
}

cj cj_gray_40x24_q85     40 24 -grayscale -quality 85
cj cj420_48x32_rst1      48 32 -quality 80 -restart 1
cj cj420_48x32_rst3b     48 32 -quality 75 -restart 3B
cj cj422_40x24_q90_opt   40 24 -sample 2x1 -quality 90 -optimize
cj cj444_24x16_q100      24 16 -sample 1x1 -quality 100
cj cj_gray_27x19_rst2b   27 19 -grayscale -quality 70 -restart 2B
# A nearly flat picture with optimised tables: one-bit codes in both.
$FF -f lavfi -i "color=c=gray:size=48x32,noise=alls=10:allf=u" -frames:v 1 \
    -pix_fmt gray "$T/flat.pgm"
cjpeg -grayscale -quality 50 -optimize -outfile cj_gray_48x32_1bit.jpg "$T/flat.pgm"
for n in cj_gray_48x32_1bit cj_gray_40x24_q85 cj420_48x32_rst1 cj420_48x32_rst3b cj422_40x24_q90_opt \
         cj444_24x16_q100 cj_gray_27x19_rst2b; do
    ref "$n.jpg"
done

# What the decoder refuses, each with the status bit it should raise.
cj cj_progressive_32x16  32 16 -progressive
cj cj_arith_32x16        32 16 -arithmetic
cj cj_12bit_32x16        32 16 -precision 12
cj cj_lossless_32x16     32 16 -lossless 1
cj cj411_32x16           32 16 -sample 4x1
printf '0;\n1;\n2;\n' > "$T/scans.txt"
cj cj_threescans_32x16   32 16 -scans "$T/scans.txt"

# Photograph-like content, so that the reduced decodes are not judged on
# sharp test patterns alone: ffmpeg's Mandelbrot source rendered at four
# times the size and reduced with an area filter (smooth gradients, soft
# detail along the set's edge, no aliasing), a little noise for grain.
# Generated; no photograph of anything.
$FF -f lavfi -i "mandelbrot=size=512x384:rate=25:start_scale=1.5:end_scale=1.5:start_x=-0.75:start_y=0.1:outer=normalized_iteration_count:inner=convergence" \
    -vf "scale=128:96:flags=area,noise=alls=3:allf=u,format=rgb24" -frames:v 1 -update 1 "$T/photo.ppm"
$FF -i "$T/photo.ppm" $BX -c:v mjpeg -pix_fmt yuvj420p -qmin 1 -q:v 3 ff420_128x96_photo.jpg
ref ff420_128x96_photo.jpg

# A larger, upright one for the RV64 system's photo album
# (examples/rv64_soc/sw/album.c), which decodes it at a quarter of its
# size: the same source closer in, on the set's edge, rendered at four
# times the size and reduced the same way. Generated; no photograph.
$FF -f lavfi -i "mandelbrot=size=768x1024:rate=25:start_scale=0.06:end_scale=0.06:start_x=-0.7453:start_y=0.1127:outer=normalized_iteration_count:inner=convergence" \
    -vf "scale=192:256:flags=area,noise=alls=3:allf=u,format=rgb24" -frames:v 1 -update 1 "$T/portrait.ppm"
$FF -i "$T/portrait.ppm" $BX -c:v mjpeg -pix_fmt yuvj420p -qmin 1 -q:v 3 ff420_192x256_portrait.jpg
ref ff420_192x256_portrait.jpg
