// What the three control units of the car say to each other. 500 kbit/s,
// standard identifiers; a lower one wins the bus.
#pragma once
#include <stdint.h>

#define ID_FAULT  0x010 // brake: a part has failed; byte 0: which one
#define ID_BRAKE  0x0a0 // brake, every 10 ms
#define ID_ENGINE 0x100 // engine, every 10 ms
#define ID_DASH   0x300 // dashboard, every 100 ms

#define FAULT_WHEEL_SENSOR 1

// ID_BRAKE:  speed in 0.1 km/h (low byte first), flags, counter
#define BRAKE_PRESSED 1
#define BRAKE_ABS     2
// ID_ENGINE: rpm (low byte first), throttle in percent, flags, counter
#define ENGINE_LIMP   1 // hears no brake unit and closes the throttle

// Three frames missing and one in reserve.
#define LOST_MS 40
