CLASS lhc_shipment DEFINITION INHERITING FROM cl_abap_behavior_handler.
  PRIVATE SECTION.
    METHODS acceptShipment FOR MODIFY
      IMPORTING keys FOR ACTION Shipment~acceptShipment RESULT result.
    METHODS recalcFreight FOR MODIFY
      IMPORTING keys FOR ACTION Shipment~recalcFreight.
    METHODS setShipmentNumber FOR DETERMINE ON SAVE
      IMPORTING keys FOR Shipment~setShipmentNumber.
    METHODS validateCarrier FOR VALIDATE ON SAVE
      IMPORTING keys FOR Shipment~validateCarrier.
    METHODS freightOf
      IMPORTING iv_carrier TYPE c
      RETURNING VALUE(rv_freight) TYPE i.
ENDCLASS.

CLASS lhc_shipment IMPLEMENTATION.

  METHOD acceptShipment.
    DATA lv_carrier TYPE c LENGTH 10.
    DATA(lv_freight) = zcl_shipment_util=>calculate( lv_carrier ).
    DATA(lv_notes) = me->freightOf( lv_carrier ).
    SELECT SINGLE carrier_id FROM zshipment
      WHERE shipment_uuid = @keys[ 1 ]-ShipmentUUID
      INTO @lv_carrier.
    CALL FUNCTION 'Z_SHIPMENT_NOTIFY'
      EXPORTING iv_carrier = lv_carrier.
    MODIFY ENTITIES OF /acme/r_shipment IN LOCAL MODE
      ENTITY Shipment
        EXECUTE recalcFreight
        FROM CORRESPONDING #( keys ).
  ENDMETHOD.

  METHOD recalcFreight.
    UPDATE zshipment SET carrier_id = 'NEW'
      WHERE shipment_uuid = @keys[ 1 ]-ShipmentUUID.
  ENDMETHOD.

  METHOD setShipmentNumber.
    READ ENTITIES OF /acme/r_shipment
      ENTITY Shipment FIELDS ( ShipmentID ) WITH CORRESPONDING #( keys )
      RESULT DATA(lt_shipments).
  ENDMETHOD.

  METHOD validateCarrier.
    DATA lv_class TYPE string VALUE 'ZCL_CARRIER_CHECK'.
    CALL METHOD (lv_class)=>check( ).
  ENDMETHOD.

  METHOD freightOf.
    DATA(lo_util) = NEW zcl_shipment_util( ).
    rv_freight = lo_util->calculate( iv_carrier ).
  ENDMETHOD.

ENDCLASS.
