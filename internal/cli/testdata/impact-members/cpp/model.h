#pragma once
#include <vector>

struct Customer {
    int id;
};

const int kMaxItems = 10;

class Order {
public:
    Customer buyer;
    std::vector<Customer> others;
    int limit() const { return kMaxItems; }
};
