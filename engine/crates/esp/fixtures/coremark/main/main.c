// CoreMark as an ordinary ESP-IDF program: from flash through the cache, with
// the tick interrupt running.
#include "coremark.h"
#include "esp_timer.h"

volatile ee_s32 seed1_volatile = 0, seed2_volatile = 0, seed3_volatile = 0x66;
volatile ee_s32 seed4_volatile = ITERATIONS, seed5_volatile = 0;
ee_u32 default_num_contexts = 1;
static int64_t t0, t1;

void start_time(void) { t0 = esp_timer_get_time(); }
void stop_time(void) { t1 = esp_timer_get_time(); }
CORE_TICKS get_time(void) { return t1 - t0; }
secs_ret time_in_secs(CORE_TICKS t) { return t / 1e6; }
void portable_init(core_portable *p, int *argc, char *argv[]) { p->portable_id = 1; }
void portable_fini(core_portable *p) { p->portable_id = 0; }

void coremark_main(void);
void app_main(void)
{
    coremark_main();
    printf("finished\n");
}
