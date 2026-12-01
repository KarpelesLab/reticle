/* Four small kernels of the kind processor benchmarks are made of,
   written for this repository: a linked list that is searched, reversed
   and sorted; a matrix product; a state machine over text; and string
   work with a record copied about. It is in the style of the well-known
   synthetic benchmarks and is neither of them: no figure from it is a
   Dhrystone or a CoreMark number, and nothing here calls it one.

   What the bench takes from it is instructions retired over clocks
   elapsed. What makes it a test is the digests it prints, which are the
   ones the same file prints when built for the development machine. */
#include "bench.h"

struct node {
    struct node *next;
    short key;
    short value;
};

#define NODES 64
static struct node pool[NODES];

static struct node *list_build(void)
{
    struct node *head = 0;
    for (int i = 0; i < NODES; i++) {
        pool[i].key = (short)(rng_next() & 0x3FF);
        pool[i].value = (short)i;
        pool[i].next = head;
        head = &pool[i];
    }
    return head;
}

static struct node *list_reverse(struct node *head)
{
    struct node *out = 0;
    while (head) {
        struct node *next = head->next;
        head->next = out;
        out = head;
        head = next;
    }
    return out;
}

static struct node *list_merge_sort(struct node *head)
{
    if (!head || !head->next)
        return head;
    struct node *slow = head, *fast = head->next;
    while (fast && fast->next) {
        slow = slow->next;
        fast = fast->next->next;
    }
    struct node *right = list_merge_sort(slow->next);
    slow->next = 0;
    struct node *left = list_merge_sort(head);
    struct node first = {0, 0, 0}, *tail = &first;
    while (left && right) {
        if (left->key <= right->key) {
            tail->next = left;
            left = left->next;
        } else {
            tail->next = right;
            right = right->next;
        }
        tail = tail->next;
    }
    tail->next = left ? left : right;
    return first.next;
}

static unsigned int list_kernel(void)
{
    struct node *head = list_build();
    unsigned int digest = 0;
    for (int key = 0; key < 0x400; key += 37) {
        for (struct node *n = head; n; n = n->next)
            if (n->key == key)
                digest += (unsigned int)n->value;
        head = list_reverse(head);
    }
    head = list_merge_sort(head);
    for (struct node *n = head; n; n = n->next)
        digest = digest * 17 + (unsigned short)n->key;
    return digest;
}

#define DIM 6
static int ma[DIM][DIM], mb[DIM][DIM], mc[DIM][DIM];

static unsigned int matrix_kernel(void)
{
    for (int i = 0; i < DIM; i++)
        for (int j = 0; j < DIM; j++) {
            ma[i][j] = (int)(rng_next() & 0xFF) - 128;
            mb[i][j] = (int)(rng_next() & 0xFF) - 128;
        }
    for (int i = 0; i < DIM; i++)
        for (int j = 0; j < DIM; j++) {
            int sum = 0;
            for (int k = 0; k < DIM; k++)
                sum += ma[i][k] * mb[k][j];
            mc[i][j] = sum;
        }
    unsigned int digest = 0;
    for (int i = 0; i < DIM; i++)
        for (int j = 0; j < DIM; j++)
            digest = digest * 31 + (unsigned int)mc[i][j];
    return digest;
}

enum state { START, INT, FRAC, EXP, WORD, BAD };

static unsigned int state_kernel(void)
{
    static const char text[] =
        "12 3.25 foo 7e9 0.5e-3 bar42 9. .5 1e 0x1F hello 123456 6.02e23 x y z 4,5;6";
    unsigned int counts[6] = {0, 0, 0, 0, 0, 0};
    for (int round = 0; round < 6; round++) {
        enum state st = START;
        for (const char *p = text;; p++) {
            char c = *p;
            int digit = c >= '0' && c <= '9';
            int alpha = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
            if (c == ' ' || c == 0 || c == ',' || c == ';') {
                counts[st]++;
                st = START;
                if (c == 0)
                    break;
                continue;
            }
            switch (st) {
            case START:
                st = digit ? INT : alpha ? WORD : c == '.' ? FRAC : BAD;
                break;
            case INT:
                st = digit ? INT : c == '.' ? FRAC : c == 'e' ? EXP : BAD;
                break;
            case FRAC:
                st = digit ? FRAC : c == 'e' ? EXP : BAD;
                break;
            case EXP:
                st = digit || c == '-' ? EXP : BAD;
                break;
            case WORD:
                st = digit || alpha ? WORD : BAD;
                break;
            default:
                break;
            }
        }
    }
    unsigned int digest = 0;
    for (int i = 0; i < 6; i++)
        digest = digest * 101 + counts[i];
    return digest;
}

struct record {
    int id;
    char name[28];
    int scores[4];
};

static int str_cmp(const char *a, const char *b)
{
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return (unsigned char)*a - (unsigned char)*b;
}

static void str_copy(char *to, const char *from)
{
    while ((*to++ = *from++))
        ;
}

static unsigned int record_kernel(void)
{
    static const char *const names[] = {"reticle", "lattice", "trellis", "apollo", "cynthion",
                                        "basys", "artix", "icestorm"};
    struct record table[8], best;
    for (int i = 0; i < 8; i++) {
        table[i].id = i;
        str_copy(table[i].name, names[i]);
        for (int k = 0; k < 4; k++)
            table[i].scores[k] = (int)(rng_next() % 1000u);
    }
    unsigned int digest = 0;
    for (int round = 0; round < 20; round++) {
        best = table[round & 7];
        for (int i = 0; i < 8; i++) {
            int order = str_cmp(table[i].name, best.name);
            if (order < 0 || (order == 0 && table[i].scores[round & 3] > best.scores[round & 3]))
                best = table[i];
        }
        digest = digest * 7 + (unsigned int)best.id + (unsigned int)best.scores[round & 3];
        table[round & 7].scores[round & 3] /= 3;
        str_copy(table[(round + 3) & 7].name, names[(round * 5) & 7]);
    }
    return digest;
}

int main(void)
{
    put_line("list", list_kernel());
    put_line("matrix", matrix_kernel());
    put_line("state", state_kernel());
    put_line("record", record_kernel());
    return 0;
}
