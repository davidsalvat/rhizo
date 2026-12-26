// A program that takes long to load: 32 MiB of zeroed data (change
// `add-cell-processes`, task 1.3; own code).
//
// Checked natively on Linux too (cells/expected.rs).
#include <stdio.h>

#define SIZE (32 << 20)

static volatile char zeros[SIZE];

int main(void) {
    int sum = 0;
    for (int i = 0; i < SIZE; i += 4096)
        sum += zeros[i];
    printf("big %d\n", sum);
    return 0;
}
