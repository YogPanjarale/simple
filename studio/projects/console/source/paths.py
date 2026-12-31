# Keeps the folders of the build machine out of the program.
import os
Import("env")
here = os.path.dirname(env.subst("$PROJECT_DIR"))
platform = env.PioPlatform()
pairs = [
    (platform.get_package_dir("framework-arduinoespressif32"), "arduino-esp32"),
    (platform.get_package_dir("framework-arduinoespressif32-libs"), "arduino-esp32-libs"),
    (env.subst("$PROJECT_DIR"), "build"),
    (os.environ["LIBRARIES"], "libraries"),
    (os.path.expanduser("~"), "home"),
]
flags = []
for folder, name in pairs:
    for form in {os.path.normpath(folder), os.path.normpath(folder).replace("\\", "/")}:
        flags.append("-ffile-prefix-map=%s=%s" % (form, name))
env.Append(CCFLAGS=flags, ASFLAGS=flags)
