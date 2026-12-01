/* CRC-32 (IEEE 802.3, reflected, polynomial 0xEDB88320) two ways: bit
   at a time and through a table the program builds. The check value of
   the nine characters "123456789" is 0xCBF43926, which is a fact about
   the CRC and not about this program. */
#include "bench.h"

static unsigned int table[256];

static unsigned int crc_bitwise(const unsigned char *p, int n)
{
    unsigned int crc = 0xFFFFFFFFu;
    while (n--) {
        crc ^= *p++;
        for (int k = 0; k < 8; k++)
            crc = (crc >> 1) ^ (0xEDB88320u & (0u - (crc & 1)));
    }
    return ~crc;
}

static unsigned int crc_table(const unsigned char *p, int n)
{
    unsigned int crc = 0xFFFFFFFFu;
    while (n--)
        crc = table[(crc ^ *p++) & 0xFF] ^ (crc >> 8);
    return ~crc;
}

#define BYTES 256
static unsigned char buffer[BYTES];

int main(void)
{
    for (unsigned int i = 0; i < 256; i++) {
        unsigned int c = i;
        for (int k = 0; k < 8; k++)
            c = (c >> 1) ^ (0xEDB88320u & (0u - (c & 1)));
        table[i] = c;
    }
    unsigned int check = crc_bitwise((const unsigned char *)"123456789", 9);
    put_line("check", check);
    for (int i = 0; i < BYTES; i++)
        buffer[i] = (unsigned char)rng_next();
    unsigned int a = crc_bitwise(buffer, BYTES);
    unsigned int b = crc_table(buffer, BYTES);
    put_line("block", b);
    if (check != 0xCBF43926u)
        return 1;
    if (a != b)
        return 2;
    return 0;
}
