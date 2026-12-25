#include "other.h"

struct Customer {};

// A qualified type is resolved directly or not at all.
struct Order {
    ext::Customer buyer;
};

struct Local {
    Customer customer;
};
