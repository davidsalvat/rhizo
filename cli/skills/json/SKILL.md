---
name: json
description: Read, check and change JSON. Use it when the person has a .json file or an answer of an API.
---
# JSON

1. Say what is at the top: a list and its length, or an object and its keys.
2. To answer a question, name the path you read, such as `orders[0].total`.
3. To change it, change only what was asked. Keep the order of the keys, and keep
   numbers as they were written: long ones lose digits when read as numbers.
4. Keep the original. Write the new one beside it, with `.new.json` at the end.
5. If it is not valid, say at which line, and what is there. Do not guess the rest.

`null`, an empty text and a missing key are three things. Do not mix them.
