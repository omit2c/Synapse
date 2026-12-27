@EndUserText.label: 'Shipment projection'
@AccessControl.authorizationCheck: #NOT_REQUIRED

@Metadata.allowExtensions: true
define root view entity /ACME/C_SHIPMENT
  provider contract transactional_query
  as projection on /ACME/R_SHIPMENT
{
  key ShipmentUUID,
      ShipmentID,
      CarrierID,
      _Carrier.CarrierName as CarrierName
}
