# SAP analyzer

The SAP analyzer follows a Fiori app from its model, through its OData service, CDS views and RAP behavior, to the ABAP handler and the tables it reads and writes. It works offline. It never links one SAP system to another by name.

It handles abapGit and ABAP File Formats layouts. The two name an object the same way, so `erp/#acme#ui_shipment.srvd.srvdsrv` and `crm/(acme)ui_shipment.srvd.acds` name the same `/ACME/UI_SHIPMENT` in their systems.

## Which system a file belongs to

1. `.synapse-sap.json` anywhere in the checkout. Its paths are relative to its own folder, and the longest matching folder wins:

   ```json
   {"systems": {"ERP": ["erp"], "CRM": ["crm"]}, "apps": {"app": "ERP"}}
   ```

   An `apps` entry links an app to a system. An app that lies inside a system's folder is linked too.
2. Otherwise the nearest folder above the file that has `.abapgit.xml`. The system is that folder's path, or `.` at the root. Without the configuration file, keys read `sap:erp/...`.
3. Otherwise the system is `?` plus the file's folder, and the file reports a gap at line 1. Nothing in it links to any other file.

A malformed `.synapse-sap.json` fails as a file and then configures nothing.

Keys are `sap:SYSTEM/TYPE/NAME`, uppercase. Types are `SRVB`, `SRVD`, `DATA` (tables, structures and CDS entities share one name space), `BDEF`, `CLAS` and `FUNC`. Apps are `fiori:FOLDER`.

A target resolves only when a fact with that exact key exists in the checkout. So an app linked to `ERP` never resolves to `CRM`, and an unlinked app's targets stay unresolved with a gap.

## What is followed

| File | Facts | Edges |
| --- | --- | --- |
| `manifest.json` with `sap.app` | `app`, `data-source`, `model` | app `uses` model; model `uses` data source; data source `consumes` the binding, and for V4 the service definition |
| `.srvb.xml`, `.srvb.json` | `service-binding` | `binds` the service definition |
| `.srvd.srvdsrv`, `.srvd.acds` | `service`, `exposure` | service `exposes` exposure; exposure `reads` entity |
| `.ddls.asddls`, `.ddls.acds` | `cds-view` or `cds-entity`, `sql-view` | `reads` from and each join; `projects`; `associates`; `redirected to` |
| `.bdef.asbdef`, `.bdef.abdl` | `behavior`, `entity-behavior`, `action`, `function`, `determination`, `validation`, `behavior-use` | entity `behavior` from the view; `defines`; `writes` persistent and draft tables; `uses` the class; `handled-by` the handler |
| `.tabl.xml`, `.tabl.ddic` | `table` or `structure` | none |
| `.clas.abap`, `.clas.locals_imp.abap`, `.clas.locals_def.abap` | `class`, `method`, `handler` | `implements`; `calls`; `reads`; `writes` |

### Manifest addresses

- V4: `/sap/opu/odata4/NS/BINDING/srvd/NS/SERVICE/VERSION/`. The binding and the service definition are both named. `sap` means no namespace.
- V2: `/sap/opu/odata/NS/NAME/`. The binding is named.

Any other OData address is a gap.

### Behavior

- A managed or unmanaged behavior needs an implementation class, from the entity or from the header. An operation that a class handles gets `handled-by` to `CLAS/POOL#ALIAS~OPERATION`.
- Standard draft actions and `determine action` are facts without a class edge. A draft action with `with additional implementation` is handled.
- A `projection` or `interface` has no handlers. Its `use action` is a `behavior-use` fact.

### ABAP

- A global class's pool is its own name. A local class's pool is the object named by its file, so `#acme#bp_shipment.clas.locals_imp.abap` and `(acme)bp_shipment.clas.locals_imp.abap` share one pool.
- A handler method has a `handler` fact and no separate `method` fact. Its calls start from the handler.
- Calls: `cls=>meth(`, `NEW cls( )->meth(`, `me->meth(`, `meth(` when the class declares it, `var->meth(` when `var` is typed in the same method, and `CALL METHOD`. `CALL FUNCTION 'X'` calls `FUNC/X`.
- Reads: `SELECT ... FROM` and each `JOIN`. Writes: `INSERT INTO`, `INSERT x FROM`, `UPDATE x`, `DELETE FROM x`, `MODIFY x FROM`. Names declared in the method are skipped, so internal tables give nothing. `FROM @host` is skipped.
- Entity statements: `READ ENTITIES OF x` reads `DATA/x`; `MODIFY ENTITIES OF x` writes it; `ENTITY alias EXECUTE op` calls the behavior operation.

## Gaps

A gap names what the analyzer did not follow. Each one is listed under its file.

| Reason | When |
| --- | --- |
| no SAP system is configured for this file | a file outside every system folder (line 1) |
| no SAP system is configured for this app | an app with no `apps` entry and no system folder |
| not an SAP OData service path | a data source address that is neither V2 nor V4 |
| OData data source has no address | an OData data source without `uri` |
| dynamic function name | `CALL FUNCTION` with a variable |
| dynamic table name | `FROM (x)`, `INSERT (x)`, `DELETE FROM (x)` |
| dynamic class name | `CALL METHOD (x)=>m` |
| dynamic method name | `->(x)` |
| method call on a variable of unknown type | `var->m(` where `var` has no type in its method; reported once per variable and method |
| extend and annotate of CDS are not followed | `extend` or `annotate` in a DDLS file |
| create, update and delete of an unmanaged entity are not followed | their handlers are not followed |
| no implementation class for this entity | a managed or unmanaged entity with handled operations and no class |

Broken input is an error, not a gap. An unclosed string, class, method, template, body or bracket, and broken XML or JSON, fail the file with its line. The last good facts stay in the index as stale, and the file counts as failed in the status.

## Not supported

- Inheritance, interfaces, attribute types, include files, and the types of parameters.
- Unqualified calls to methods outside the class, and calls on a `me->` attribute.
- The whole ABAP language. Statements the readers do not know are ignored. Keywords used as names are not handled.
- Projections, interfaces and behavior definitions beyond their header and operations.
- Any object not in the table above, such as function modules, includes, data elements and messages. Their names still resolve where another file names them.
- Calls into other SAP systems. Those are always unresolved.
