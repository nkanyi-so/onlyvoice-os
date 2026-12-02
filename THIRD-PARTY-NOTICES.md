# Third-party notices

OnlyVoice is released under the MIT licence (see `LICENSE`). It builds on other
open-source work. The full dependency list, with each crate's licence, is in
`Cargo.lock` and `package-lock.json`.

## transcribe-rs

The speech engines (whisper.cpp and Parakeet over ONNX) are driven through
[`transcribe-rs`](https://github.com/cjpais/transcribe-rs), extracted from the
Handy project. It is used under the MIT licence, which requires this notice to
be kept:

```
MIT License

Copyright (c) 2025 Ilya Stupakov

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Geist and Geist Mono

The typefaces of the window and the pill, bundled with the app through the
`@fontsource-variable/geist` and `@fontsource-variable/geist-mono` npm
packages. Nothing is fetched at run time.

Copyright 2024 The Geist Project Authors (https://github.com/vercel/geist-font).
Licensed under the SIL Open Font License, Version 1.1:
https://openfontlicense.org
