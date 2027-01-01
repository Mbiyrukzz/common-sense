#include <stdbool.h>
#include <stdint.h>

int64_t sum(int32_t count, bool (*is_wanted)(int32_t)) {
    int64_t sum = 0;
    for (int32_t i = 0; i < count; i++)
        if (is_wanted(i)) sum += i;
    return sum;
}
