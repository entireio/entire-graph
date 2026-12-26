// Valid C constructs that the pinned grammar must keep.
// pin: enum color
// pin: field point.x
// pin: field point.y
// pin: field value.f
// pin: field value.i
// pin: function add
// pin: function main
// pin: macro LIMIT
// pin: struct point
// pin: type point_t
// pin: union value
#include <stdio.h>

#define LIMIT 3

typedef struct point {
    int x;
    int y;
} point_t;

enum color { RED, GREEN };

union value { int i; float f; };

static int add(int a, int b) {
    return a + b;
}

int main(void) {
    point_t p = {.x = 1, .y = 2};
    printf("%d\n", add(p.x, p.y));
    return 0;
}
