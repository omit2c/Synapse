# React and TypeScript analysis

Synapse reads `.ts`, `.tsx`, `.mts` and `.cts` files. It records what each file defines, which names it uses and which it cannot resolve. It never runs the project. JavaScript files are not read yet.

The example feature is the fictional shop in [`fixtures/shop`](../../fixtures/shop). Its [expected results](../../fixtures/shop/expected.json) were written by hand from the sources, and the tests in [`tests/react_path.rs`](../../tests/react_path.rs) check the analyzer against them.

## Keys

Every key starts with `ts:` and the file path without its code extension and without a trailing `/index`. A root `index.ts` is `ts:.`.

| Key | Meaning |
| --- | --- |
| `ts:web/src/form` | A module (a file). |
| `ts:web/src/form#name` | A top-level definition or export. |
| `ts:web/src/form#Owner.member` | A class or object-literal member that is a function. |
| `ts:web/src/form#default` | The default export. |
| `ts:web/src/form#test:TITLE` | A test with a literal title. |
| `npm:react` | A package from outside the checkout. |

## What is followed

- **Facts.** Functions and components (a component is an uppercase name whose body has JSX), classes and their methods, constants, interfaces, types and enums, renamed or re-exported names, and tests written as `test` or `it`, with `.only` or `.skip`, whether global or imported from a package.
- **Imports.** Each import, `export ... from`, `require("x")` and `import("x")` with a literal specifier gives an `imports` edge from the module.
- **Uses.** A bound name gives an edge: `calls` for a call or `new`, `renders` for a JSX component, `references` for any other use, including types and `onSubmit={submit}`. `api.submit()` after `import * as api` is a call of `api`'s `submit`. `x.member()` on another bound name gives a `references` edge to `x` and a `calls` edge to `x.member`. `this.member()` calls the member of the enclosing class, except inside a nested function that has its own `this`.
- **Exports.** A renamed export or a re-exported name gives an `exports` edge. `export * from "./x"` gives a `forwards` edge, and a name missing from one module is looked up in the modules it forwards to.
- **Scopes.** A parameter, destructured name, block, loop variable, catch binding, hoisted function or nested function shadows an import or definition, and then no edge is made.

Edges start at the smallest enclosing fact. Nested functions are not facts, so their uses belong to the function they sit in.

## How specifiers resolve

- A relative specifier is joined with the file's folder. A specifier that leaves the checkout is a gap.
- A specifier matching `paths` in the nearest `tsconfig.json` uses the longest matching pattern and its first target. `baseUrl` anchors those targets, and a relative `extends` is followed to any file named `tsconfig*.json`. Comments and trailing commas are allowed.
- A specifier that starts with the `name` of a `package.json` in the checkout leads to that package's source. Its `exports` are read with exact subpaths, `*` patterns and nested conditions. The conditions are not chosen between: Synapse takes the one target that is a TypeScript file in the checkout, since the others are usually build output. Without `exports`, the same goes for `source`, `types`, `typings`, `module` and `main`, or `index` if none is set, and any other subpath is a file in the package.
- Anything else is an external package.
- Imports of files that are never code, such as `./form.css` or `./logo.svg`, give no edge and no gap.

Targets are lexical. Whether a target exists is for the graph to decide: a missing one shows as unresolved, and a name forwarded through a barrel is found through its `forwards` edges.

## Gaps

A gap is recorded where the analyzer cannot be sure of a target. It is never guessed.

- `import(expr)` or `require(expr)` with a computed specifier.
- A computed call on a bound name, such as `handlers[name]()`.
- A call or `new` of a name bound nowhere, other than a known global such as `fetch`, `console` or `describe`.
- A JSX component, uppercase and bound nowhere.
- An import that leaves the checkout, or an alias whose `tsconfig.json` cannot be read.
- An import of a package in the checkout that names no TypeScript file for it, such as only `dist/index.js`, or several different ones. The same goes for a subpath that is not exported, and for a name that several `package.json` have.

A file with a syntax error, or nested deeper than 1000 levels, is not analyzed. The indexer keeps its last good facts as stale.

## Known limits

- A package of the checkout is recognized by its name alone. Synapse does not check that the importing project depends on it or that it belongs to the same workspace. Build output is not traced back to its source, and `imports` in `package.json` is not read.
- An import that relies on `baseUrl` alone, such as `components/button`, is treated as a package.
- Only the first target of a `paths` pattern is used, and `extends` from a package or as a list is ignored.
- An import of a default or renamed export leads to the export, and its `exports` edge leads on to the definition. A member called through one, such as `client.submit()` after `export { client } from "./api"`, stays unresolved.
- `export * as ns from "./x"` gives no `forwards` edge, so `ns.member` is not followed. `export =` is not read.
- Types and values share one namespace, so a type named like an import hides that import. That loses an edge rather than making a wrong one.
- An inherited member called through `this` stays unresolved.
- Computed member names are not facts, and their contents belong to the enclosing fact.
- In a file where the parser rejects `typeof import("x")` as a type argument, those types are skipped.
