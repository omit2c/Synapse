CLASS zcl_shipment_util DEFINITION PUBLIC FINAL CREATE PUBLIC.
  PUBLIC SECTION.
    CLASS-METHODS calculate
      IMPORTING iv_carrier TYPE c
      RETURNING VALUE(rv_freight) TYPE i.
ENDCLASS.

CLASS zcl_shipment_util IMPLEMENTATION.
  METHOD calculate.
    rv_freight = 42.
  ENDMETHOD.
ENDCLASS.
