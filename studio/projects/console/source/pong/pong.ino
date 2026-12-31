#include <Adafruit_NeoPixel.h>
#include <Wire.h>
#include <Adafruit_GFX.h>
#include <Adafruit_SSD1306.h>

// OLED display size
#define SCREEN_WIDTH 128
#define SCREEN_HEIGHT 64

// OLED I2C address
#define OLED_RESET -1
Adafruit_SSD1306 display(SCREEN_WIDTH, SCREEN_HEIGHT, &Wire, OLED_RESET);

// NeoPixel configuration
#define LED_PIN 3
#define NUM_LEDS 16
Adafruit_NeoPixel strip(NUM_LEDS, LED_PIN, NEO_GRB + NEO_KHZ800);

// Player button pins
#define PLAYER1_BUTTON 6
#define PLAYER2_BUTTON 7

// Game variables
int ballPosition = NUM_LEDS / 2;
int ballDirection = 1; // 1: Right, -1: Left
int player1Score = 0;
int player2Score = 0;
int gameSpeed = 200; // Ball movement speed in ms

// Endzones
#define ENDZONE_WIDTH 2

void setup() {
  pinMode(PLAYER1_BUTTON, INPUT_PULLUP);
  pinMode(PLAYER2_BUTTON, INPUT_PULLUP);

  // Initialize LED strip
  strip.begin();
  strip.show();
  strip.clear();

  // Initialize OLED
  if (!display.begin(SSD1306_SWITCHCAPVCC, 0x3C)) {
    for (;;); // Stop if OLED initialization fails
  }
  display.clearDisplay();
  display.display();

  // Display welcome message
  showScore();
}

void loop() {
  // Move the ball
  ballPosition += ballDirection;

  // Check endzone collisions
  if (ballPosition < ENDZONE_WIDTH) {
    // Player 1's endzone
    if (digitalRead(PLAYER1_BUTTON) == LOW) {
      ballDirection = 1; // Bounce back
      increaseSpeed();
    } else {
      player2Score++; // Player 2 scores
      resetBall(-1);
    }
  } else if (ballPosition >= NUM_LEDS - ENDZONE_WIDTH) {
    // Player 2's endzone
    if (digitalRead(PLAYER2_BUTTON) == LOW) {
      ballDirection = -1; // Bounce back
      increaseSpeed();
    } else {
      player1Score++; // Player 1 scores
      resetBall(1);
    }
  }

  // Update LED strip
  updateLEDs();

  // Display score on OLED
  showScore();

  // Wait before moving the ball again
  delay(gameSpeed);
}

void resetBall(int direction) {
  ballPosition = NUM_LEDS / 2;
  ballDirection = direction;
  gameSpeed = 200; // Reset speed
}

void increaseSpeed() {
  gameSpeed = max(50, gameSpeed - 10); // Decrease delay, minimum 50ms
}

void updateLEDs() {
  strip.clear();

  // Mark endzones
  for (int i = 0; i < ENDZONE_WIDTH; i++) {
    strip.setPixelColor(i, strip.Color(255, 0, 0)); // Player 1 endzone
    strip.setPixelColor(NUM_LEDS - 1 - i, strip.Color(255, 0, 0)); // Player 2 endzone
  }

  // Display ball
  strip.setPixelColor(ballPosition, strip.Color(255, 255, 255));

  // Show LEDs
  strip.show();
}

void showScore() {
  display.clearDisplay();
  display.setTextSize(2);
  display.setTextColor(SSD1306_WHITE);

  // Player 1 score
  display.setCursor(10, 20);
  display.print("P1: ");
  display.print(player1Score);

  // Player 2 score
  display.setCursor(70, 20);
  display.print("P2: ");
  display.print(player2Score);

  display.display();
}
