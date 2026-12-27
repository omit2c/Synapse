@AbapCatalog.sqlViewName: 'ZRSHIPMENT'
@AccessControl.authorizationCheck: #NOT_REQUIRED

define root view entity /ACME/R_SHIPMENT
  as select from zshipment as s
    left outer join zcarrier as c on c.carrier_id = s.carrier_id
  association [0..1] to ZI_CARRIER as _Carrier on $projection.CarrierID = _Carrier.CarrierID
{
  key s.shipment_uuid as ShipmentUUID,
      s.shipment_id as ShipmentID,
      s.carrier_id as CarrierID,
      c.carrier_name as CarrierName,
      _Carrier
}
