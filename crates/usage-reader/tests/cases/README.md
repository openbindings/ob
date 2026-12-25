# The cases of the Usage 7.7 kind

The 404 cases and the folder `files` are unchanged copies from openbindings/spec at
`f0f6a59adbb9a02d9fa7a833270780395e2efcd6`, folder `binding-specs/usage-7.7/conformance`. The
README and `format.json` there say what they mean. Change nothing here by hand. To take a later
text, copy the files again and name its commit here.

`messages.json` is ob's own: what ob says in the end of a case. The kind's text has no words
for it.

Five cases do not apply. Usage's own library reads the file, and it refuses the whole file
where the text refuses less. Refusing is always allowed (US77-005), and ob says `notSupported`:

- `format-two-defaults`, `format-two-defaults-named`, `format-two-defaults-other` and
  `format-two-defaults-inherited`: a command has two default outputs.
- `format-select-no-value`: `select` names a flag that takes no value. The text refuses only a
  binding that chooses an output with it.
