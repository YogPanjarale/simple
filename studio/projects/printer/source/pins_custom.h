/**
 * Printer of the demo: one RP2040, all 30 pins in use. As far as possible the
 * pins of Marlin's Raspberry Pi Pico; the module keeps 23, 24, 25 and 29 for
 * itself, a board of its own has them for the display.
 */
#pragma once

#include "rp2040/env_validate.h"

#define BOARD_INFO_NAME "Faultline Printer"
#define DEFAULT_MACHINE_NAME "Faultline Printer"

#ifndef MARLIN_EEPROM_SIZE
  #define MARLIN_EEPROM_SIZE 0x1000U
  #define FLASH_EEPROM_EMULATION
#endif

#define X_STOP_PIN 0
#define Y_STOP_PIN 1
#define Z_STOP_PIN 2

#define X_STEP_PIN 3
#define X_DIR_PIN 6
#define X_ENABLE_PIN 7
#define Y_STEP_PIN 8
#define Y_DIR_PIN 9
#define Y_ENABLE_PIN X_ENABLE_PIN
#define Z_STEP_PIN 10
#define Z_DIR_PIN 11
#define Z_ENABLE_PIN X_ENABLE_PIN
#define E0_STEP_PIN 12
#define E0_DIR_PIN 13
#define E0_ENABLE_PIN X_ENABLE_PIN

// All four drivers on one serial line, told apart by MS1 and MS2.
#define SERIAL1_TX_PIN 4
#define SERIAL1_RX_PIN 5
#if HAS_TMC_UART
  #define X_HARDWARE_SERIAL MarlinSerial1
  #define Y_HARDWARE_SERIAL MarlinSerial1
  #define Z_HARDWARE_SERIAL MarlinSerial1
  #define E0_HARDWARE_SERIAL MarlinSerial1
  #define X_SLAVE_ADDRESS 0
  #define Y_SLAVE_ADDRESS 1
  #define Z_SLAVE_ADDRESS 2
  #define E0_SLAVE_ADDRESS 3
  #define TMC_BAUD_RATE 115200
#endif

#define HEATER_0_PIN 14
#define HEATER_BED_PIN 15
#define FAN0_PIN 28

#define TEMP_0_PIN A0  // GP26
#define TEMP_BED_PIN A1  // GP27

#define SDCARD_CONNECTION ONBOARD
#define SD_DETECT_PIN -1
#define SD_MISO_PIN 16
#define SD_SS_PIN 17
#define SD_SCK_PIN 18
#define SD_MOSI_PIN 19

#define BTN_EN1 20
#define BTN_EN2 21
#define BTN_ENC 22

// ST7920, serial: chip select, data, clock.
#define LCD_PINS_RS 23
#define LCD_PINS_EN 24
#define LCD_PINS_D4 25
#define BEEPER_PIN 29
