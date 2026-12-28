# Gate 1 walkthrough, 27 December 2026

Does the first milestone hold together, from an empty state directory to a resumed task? We walked through it once with the release build, on copies of [`fixtures/shop`](../../fixtures/shop) and [`fixtures/shipping`](../../fixtures/shipping). It passes, with the findings below. A single walkthrough shows that the path works. It is not a measurement.

## Setup

macOS 27.3 on Apple Silicon, `synapse` built with `cargo build --release --locked` at `d5fa45e`, an empty state directory, a free port and Chrome.

## Steps

| Step | What happened |
| --- | --- |
| Start empty | `status` said `stopped`. After `serve` and two `init` calls both checkouts were `ready`, with no failed files. |
| Locate the React feature | `explore` led from `CheckoutForm` through `submitOrder` and `client.submit` to `post`. The unused `legacy/submitOrder.ts` stayed out. |
| Locate the SAP feature | `explore` led from the Fiori app through the OData binding, the service, CDS and RAP to the ABAP handlers and `ZSHIPMENT`. The CRM system, which has objects of the same names, stayed out. Four missing targets and two gaps were reported. |
| View the sources without an agent | In the browser, search, one click and **Trace** showed the source lines and both directions for each feature. No request left the machine and the console stayed empty. |
| Query within a budget | `find`, `context`, `explore` and `impact` at 100, 300, 800 and 2000 tokens. All 16 answers stayed within the budget by Synapse's own estimate and counted what they left out. |
| Edit and resume | After one edit to `orders/submitOrder.ts`, `resume` named that file and marked only the evidence in it as changed. The source handle from before the edit was refused as stale. |
| Rebuild | Both notes on facts, the saved task and the personal note were still there. Only the note that cites the edited file was marked stale. |

## Findings

- **A name that does not exist looks like a fact without connections.** *Fixed after the walkthrough.* `explore` and `impact` answer with no items and exit code 0, and do not say that nothing matched. `CheckoutForm#CheckoutForm` hits this too, because a subject has to be the full key, the plain name or a handle.
- **A name that several apps share is a dead end.** *Fixed after the walkthrough.* `impact` and `explore` list the candidates without saying how to choose one, and a `--path` inside one app does not narrow them. ABAP's own notation, such as `zcl_x=>method`, is not recognised. Agents that asked this way in two public projects went back to text search. With the full key the answers were there.
- **Nobody can write a note on a fact yet.** Notes are stored, shown and kept, but no command, page or tool creates them. For this walkthrough we wrote two into the scratch database. Curation is planned.
- **Search results from two SAP systems look alike.** *Fixed after the walkthrough.* Searching for `acceptShipment` lists the CRM handler first. Only the path tells it apart from the ERP one.
- At 100 tokens an answer has no room for a single item and holds only the counts.

## Platforms

The walkthrough ran on one Mac. On the other systems, CI runs the test suite (Linux, Windows and macOS) and the native smoke test (Intel and ARM64 on all three). The browser tests run on Linux only. Not tested: the full walkthrough on Linux or Windows, Docker, and large projects.
