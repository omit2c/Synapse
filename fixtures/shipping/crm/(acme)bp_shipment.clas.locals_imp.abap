CLASS lhc_shipment DEFINITION INHERITING FROM cl_abap_behavior_handler.
  PRIVATE SECTION.
    METHODS acceptShipment FOR MODIFY
      IMPORTING keys FOR ACTION Shipment~acceptShipment RESULT result.
ENDCLASS.

CLASS lhc_shipment IMPLEMENTATION.

  METHOD acceptShipment.
    DATA(lv_count) = 0.
  ENDMETHOD.

ENDCLASS.
