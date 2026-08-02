# offline-bitcoin-atm

A Bitcoin ATM (coins only) with Lightning Network support, running **fully offline** on an ESP32. It accepts physical euro coins, generates an LNURL-withdraw QR code locally — no internet connection needed for operation — and shows it on an e-paper display (or the 3.5" touchscreen of the JC3248W535C ESP32-S3 variant) for the user to scan with any Lightning wallet.

<img src="docs/assets/photos/ATM_Photo_1.jpg" width="480" alt="Assembled Offline Bitcoin ATM">

## 📖 Documentation

**Full documentation lives at <https://f321x.github.io/offline-bitcoin-atm/docs/>** — build guide, bill of materials, wiring, 3D-printed case, flashing, configuration, and developer/architecture docs.

- ⚡ **Flash a device from your browser:** <https://f321x.github.io/offline-bitcoin-atm/> (Chrome/Edge, no tools needed)
- 🛠️ **Build one:** [Bill of Materials](https://f321x.github.io/offline-bitcoin-atm/docs/bill-of-materials.html) → [Hardware Assembly](https://f321x.github.io/offline-bitcoin-atm/docs/hardware/index.html) → [Flashing](https://f321x.github.io/offline-bitcoin-atm/docs/firmware/index.html) → [Configuration](https://f321x.github.io/offline-bitcoin-atm/docs/configuration.html)
- 🧑‍💻 **Hack on the firmware:** [Architecture](https://f321x.github.io/offline-bitcoin-atm/docs/development/index.html) · [Building & Testing](https://f321x.github.io/offline-bitcoin-atm/docs/development/building-and-testing.html)

The documentation sources are in [`docs/`](docs/) and are built with Sphinx — see [Contributing](https://f321x.github.io/offline-bitcoin-atm/docs/contributing.html) to build them locally.

## Credits

This project builds on the work of [@21isenough's LightningATM](https://github.com/21isenough/LightningATM), the [LNbits FOSSA](https://github.com/lnbits/fossa) protocol, [Axel Hamburch's assembly guide](https://ereignishorizont.xyz/lightning-atm/), and [@marcelhino's OrangeClock](https://github.com/marcelhino/orangeclock). See the [introduction](https://f321x.github.io/offline-bitcoin-atm/docs/introduction.html#special-thanks) for full acknowledgements.

## License

[MIT](LICENSE)
