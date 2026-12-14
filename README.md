# Lib + CLI to read out Zyaura ZGm053U sensors via USB-HID

This repo consists of a `no_std` library for parsing the actual sensor readings from the device, and a (`yes_std`)
example implementation of the main trait in a PC CLI program.

Most of the reverse-engineering necessary has already been done by other people, notably
[uucidl/uu.co2-reader](https://github.com/uucidl/uu.co2-reader). Note that for some reason most online resources
regarding this sensor need to decrypt the output of the sensor with some magic table. However, my device just gives out
the data unencrypted. But also, I don't really have an idea how USB HID works so...

My device is a rebrand of [ZGm053U](https://www.zyaura.com/product-detail/zgm053u/) namely
[airco2ntrol-mini](https://www.tfa-dostmann.de/produkt/co2-monitor-airco2ntrol-mini-31-5006/) by tfa.
Interestingly, tfa doesn't even advertise the capability of the device to read out anything from the USB port.

If, at some point, I figure out how to have an ESP32-S3 act as a USB-HID host using rust, I might also add a program
that reads out the sensor using the ESP32 and publishes it somewhere over the ~rainbow~ wifi.

## CLI usage

The CLI works on linux, for other OSes YMMV. It logs approx every 5 seconds the latest co2 and temperature readings to
a csv file in the directory the CLI was invoked.

```bash
cargo run -r --features pc
```

Pass `--with-dash` to also start the Python visualization dashboard (via `visualize/main.py`) when the CLI starts:

```bash
cargo run -r --features pc -- --with-dash
```

Alternatively, pass `--with-rust-visualization` to use the built-in Rust visualization server instead.
It serves an HTML page (charts rendered client-side with d3.js) directly from the CLI process on
`http://0.0.0.0:51000` — no Python required:

```bash
cargo run -r --features pc -- --with-rust-visualization
```

The Rust server reads the same `log.csv` the CLI writes (in the current working directory), filters it by
time window and downsamples it with the LTTB algorithm (or naive sampling, like the Python app). The web
assets in `web/` are embedded into the binary at compile time, and responses are compressed with
`tower-http`. To try the visualization without a connected sensor, run the standalone example:

```bash
cargo run -r --features pc --example viz_server
```

You might get some permission errors when your user does not have permissions to directly access HID devices.
How do HID Keyboards work then, you ask? `¯\_(ツ)_/¯`
In any case, if you don't want to do the responsible thing and create the udev rules, you can always run the CLI with
sudo, but you wouldn't just run some random rust binary with sudo on your machine, right?
Just for completeness, this would be the command you would **not** use:

```bash
cargo build -r --features pc && sudo ./target/release/co2_cli
```

If you want some plots, you can run the `visualize/main.py` file, which will start a python Dash application, e.g.:

```bash
cd visualize/
uv run main.py
```

(or just use the Rust visualization via `--with-rust-visualization`, see above). It will look like this:

![](./visualize/example.png)

## Sensor outputs

The sensor periodically (~0.5-2 times per second) provides some HID reports that contain co2/temp readings or some
other values that few people seem to have figured out so far what they mean. In addition to reading co2 and temp, this
library also tries to find out when the readings are "out of spec". The device shows values up to 3000pm on the
display. Higher values will only show "HI". However, if you only read the co2 values from the sensor (opcode `0x50`),
at some point you will get low values again (mostly 1065), so you don't know that this reading is actually invalid.
I found that packages with opcode `0x6e` decrease somewhat linearly with increasing co2 values. So my bandaid solution
is to watch this value, and when it's lower than some value, the reading will be marked as "invalid" which would
correspond to values being out of range of the original spec (..3000ppm).

## Further Reading

* https://www.zyaura.com/product-detail/zgm053u/
* https://github.com/uucidl/uu.co2-reader
* https://hackaday.io/project/5301-reverse-engineering-a-low-cost-usb-co-monitor/log/17909-all-your-base-are-belong-to-us
* https://revspace.nl/CO2MeterHacking
