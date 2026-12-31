// The normal `assert` puts the path of the source file into the program. This one only stops, 2026-12-31.
#include <stdlib.h>
#undef assert
#define assert(x) ((x) ? (void)0 : abort())
#ifndef static_assert
#define static_assert _Static_assert
#endif
