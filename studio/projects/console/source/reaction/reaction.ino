#include <Adafruit_NeoPixel.h>
#include <Adafruit_SSD1306.h>
#include <Wire.h>

#define NUM_LEDS 16
#define DATA_PIN 3

#define RED_BUTTON 8
#define GREEN_BUTTON 9
#define BLUE_BUTTON 10
#define YELLOW_BUTTON 20

#define OLED_RESET -1
Adafruit_SSD1306 display(OLED_RESET);

Adafruit_NeoPixel strip(NUM_LEDS, DATA_PIN, NEO_GRB + NEO_KHZ800);

unsigned long reactionTime;
unsigned long startTime;
bool waitingForYellow = false;
bool gameInProgress = false;

void setup() {
  Serial.begin(9600);

  // Initialize the LED strip
  strip.begin();
  strip.show();

  // Initialize the buttons as inputs with pullup resistors
  pinMode(RED_BUTTON, INPUT_PULLUP);
  pinMode(GREEN_BUTTON, INPUT_PULLUP);
  pinMode(BLUE_BUTTON, INPUT_PULLUP);
  pinMode(YELLOW_BUTTON, INPUT_PULLUP);

  // Initialize the OLED display
  if (!display.begin(SSD1306_PAGEADDR, OLED_RESET)) {
    Serial.println(F("SSD1306 allocation failed"));
    for (;;);
  }

  display.display();
  delay(2000); // Show splash screen for 2 seconds
  display.clearDisplay();

  // Start with instructions on the OLED
  display.setTextSize(1);
  display.setTextColor(SSD1306_WHITE);
  display.setCursor(0, 0);
  display.print("Press the large button");
  display.setCursor(0, 10);
  display.print("when LEDs change to yellow.");
  display.display();
  delay(3000);
}

void loop() {
  // Game begins when the user presses the large button
  if (digitalRead(RED_BUTTON) == LOW || digitalRead(GREEN_BUTTON) == LOW || digitalRead(BLUE_BUTTON) == LOW || digitalRead(YELLOW_BUTTON) == LOW) {
    startGame();
  }

  // Check if the game is in progress
  if (gameInProgress) {
    // Flash LEDs in a random pattern, then wait for yellow
    flashLEDs();
    waitForYellowPress();
  }
}

void startGame() {
  gameInProgress = true;
  display.clearDisplay();
  display.setCursor(0, 0);
  display.print("Game Started");
  display.display();
  delay(1000);
}

void flashLEDs() {
  // Flash the LEDs in a random sequence
  for (int i = 0; i < NUM_LEDS; i++) {
    // Set all LEDs to off
    strip.setPixelColor(i, strip.Color(0, 0, 0));
  }
  strip.show();

  delay(random(500, 1000)); // Wait a random amount of time
  
  // Flash a random sequence
  for (int i = 0; i < NUM_LEDS; i++) {
    int color = random(3);  // Randomly choose red, green, or blue
    if (color == 0) {
      strip.setPixelColor(i, strip.Color(255, 0, 0)); // Red
    } else if (color == 1) {
      strip.setPixelColor(i, strip.Color(0, 255, 0)); // Green
    } else {
      strip.setPixelColor(i, strip.Color(0, 0, 255)); // Blue
    }
  }
  strip.show();

  delay(random(500, 1000)); // Random wait time before yellow
  
  // Now flash yellow at a random position
  int yellowPos = random(NUM_LEDS);
  for (int i = 0; i < NUM_LEDS; i++) {
    if (i == yellowPos) {
      strip.setPixelColor(i, strip.Color(255, 255, 0)); // Yellow
    } else {
      strip.setPixelColor(i, strip.Color(0, 0, 0)); // Off
    }
  }
  strip.show();
  
  startTime = millis();  // Start timing when yellow appears
  waitingForYellow = true;
}

void waitForYellowPress() {
  // Wait for the user to press the large button
  if (waitingForYellow) {
    if (digitalRead(YELLOW_BUTTON) == LOW) {
      reactionTime = millis() - startTime;
      displayReactionTime(reactionTime);
      gameInProgress = false;
      waitingForYellow = false;
    }
  }
}

void displayReactionTime(unsigned long time) {
  display.clearDisplay();
  display.setCursor(0, 0);
  display.print("Reaction Time:");
  display.setCursor(0, 10);
  display.print(time);
  display.print(" ms");
  display.display();
  delay(3000); // Display the reaction time for 3 seconds
}



