# The cases of the Usage 7.7 kind

The 517 cases and seven files in `files` come from the OpenBindings
specification under `binding-specs/usage-7.7/conformance`. The file hashes
below identify this snapshot. The distribution checks the shared files byte
for byte.

`messages.json` is ob's own: what ob says in the end of a case. The kind's text has no words
for it.

The five output-choice cases previously refused as whole files now use their original
expectations alongside the other 512. In particular, `format-two-defaults-other`
requests one `x --json` run. The four ambiguous or unusable choices must start nothing.
Upstream Usage 7.7.0 rejects these files. The adapter applies the local rules US77-022
and US77-023 to the recovered declaration facts.

```text
48f390c6f6ba72a7fffab1cde5d405f6af5c75ab993b37bec5e9c13c767a2431  binding.json
1a7e2ecec577ba04fb46cb822fed4d963b6d4f093f683c6c3bd10af87bea9139  files/curl.usage.kdl
8f070e9f4a806cdb3e0b7e621bcd721d10bace5344e093a78ee22ae1d497d5f8  files/git.usage.kdl
1ee9a5223b47e7449175a49eab14adc3949ac2ddddc064ee21c1144041d47e8d  files/outputs.usage.kdl
b936cff528b2e076a70f44ab60856d35119cae7e62729e913922c88dfb7fd148  files/papers.usage.kdl
86bbd29a8273e26b4a5620b3314ddc5e656fc2cf6ed0062e4a62b6b84d6f44d7  files/rg.usage.kdl
0b4fecce056de3fd1503520d78deb0c42f96d410b38821a40c572746289d5b62  files/t.usage.kdl
1c4b2f01f189e9319fdfca734e899ed0d215abaecd2bd61fe6fc1501082dfa52  files/unknown.usage.kdl
e0bb72a42b4a8e32028e86ed1127dd8c0a373e5b6c8d318de8f523cdcea53958  lines.json
d9545ca1da82688e3c3a768d102cd90178b1b697fbc7603aad2383bdedb5c41e  outcomes.json
145c949c47c4dc67b3941eae21ee18b3491d8b9e735aba0fdbf378f29563350f  source.json
6d18d893740a9acf44e71f95b68db4af01924842ae2a1c950edd453852e4ef57  streams.json
06c39b7fbd92b5f17db2c246eac4e5e666e4ffd7e0a5fa953de7a5e99b174aa5  tools.json
78e9d8834a96423608bd732c0a78ede597509357936953851a4958653d38b232  values.json
78decc8c81f62d0cc3a2d64f89cfda0272a252c594d1db53d1fe55b413dcac2e  words.json
```
