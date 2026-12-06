# rtl_433 native port tracker

Upstream source: `merbanan/rtl_433`, 397 registered protocols in 345 device files.
Status is per `r_device` symbol, not per C file: a file can define several protocols.
`partial` means a native parser exists but does not yet cover every model/variant the C decoder lists. `unsupported` marks decoders that need a different PHY or runtime configuration: the three LoRa decoders (native ISM has no LoRa demodulator), `flex_decoder` (user-defined runtime protocol), and `new_template` (upstream example template).

Current totals: **385 ported**, **7 partial**, **0 pending**, **5 unsupported** (397 total).

| State | Protocol | rtl_433 name | Modulation | C file |
|---|---|---|---|---|
| ported | `abmt` | Amazon Basics Meat Thermometer | OOK_PULSE_PCM | `abmt.c` |
| ported | `acurite_rain_896` | Acurite 896 Rain Gauge | OOK_PULSE_PPM | `acurite.c` |
| ported | `acurite_th` | Acurite 609TXC Temperature and Humidity Sensor | OOK_PULSE_PPM | `acurite.c` |
| ported | `acurite_txr` | Acurite 592TXR temp/humidity, 592TX temp, 5n1, 3n1, Atlas weather station, 515 fridge/freezer, 6045 lightning, 899 rain, 1190/1192 leak | OOK_PULSE_PWM | `acurite.c` |
| ported | `acurite_986` | Acurite 986 Refrigerator / Freezer Thermometer | OOK_PULSE_PPM | `acurite.c` |
| ported | `acurite_985` | Acurite/Chaney 985 Refrigerator / Freezer Thermometer | OOK_PULSE_PPM | `acurite.c` |
| ported | `acurite_606` | Acurite 606TX / Technoline TX960 Temperature Sensor | OOK_PULSE_PPM | `acurite.c` |
| ported | `acurite_00275rm` | Acurite 00275rm,00276rm Temp/Humidity with optional probe | OOK_PULSE_PWM | `acurite.c` |
| ported | `acurite_590tx` | Acurite 590TX Temperature with optional Humidity | OOK_PULSE_PPM | `acurite.c` |
| ported | `acurite_01185m` | Acurite Grill/Meat Thermometer 01185M | OOK_PULSE_PWM | `acurite_01185m.c` |
| ported | `akhan_100F14` | Akhan 100F14 remote keyless entry | OOK_PULSE_PWM | `akhan_100F14.c` |
| ported | `alectov1` | AlectoV1 Weather Sensor (Alecto WS3500 WS4500 Ventus W155/W044 Oregon) | OOK_PULSE_PPM | `alecto.c` |
| ported | `alps_fwb1u545_car_remote` | Alps FWB1U545 Car Remote | FSK_PULSE_MANCHESTER_ZEROBIT | `alps_fwb1u545.c` |
| ported | `ambient_weather` | Ambient Weather F007TH, TFA 30.3208.02, SwitchDocLabs F016TH temperature sensor | OOK_PULSE_MANCHESTER_ZEROBIT | `ambient_weather.c` |
| ported | `ambientweather_tx8300` | Ambient Weather TX-8300 Temperature/Humidity Sensor | OOK_PULSE_PPM | `ambientweather_tx8300.c` |
| ported | `ambientweather_wh31e` | Ambient Weather WH31E Thermo-Hygrometer Sensor, EcoWitt WH40/WN20 rain gauge, WS68 weather station | FSK_PULSE_PCM | `ambientweather_wh31e.c` |
| ported | `ant_antplus` | ANT and ANT+ devices | FSK_PULSE_PCM | `ant_antplus.c` |
| ported | `apator_metra_eitn30` | Apator Metra E-ITN 30 heat cost allocator | FSK_PULSE_PCM | `apator_metra_eitn30.c` |
| ported | `apator_metra_erm30` | Apator Metra E-RM 30 water meter | FSK_PULSE_PCM | `apator_metra_erm30.c` |
| ported | `arad_ms_meter` | Arad/Master Meter Dialog3G water utility meter | FSK_PULSE_MANCHESTER_ZEROBIT | `arad_ms_meter.c` |
| ported | `archos_tbh` | TBH weather sensor | FSK_PULSE_PCM | `archos_tbh.c` |
| ported | `arexx_ml` | Arexx Multilogger IP-HA90, IP-TH78EXT, TSN-70E | FSK_PULSE_MANCHESTER_ZEROBIT | `arexx_ml.c` |
| ported | `astrostart_2000` | Astrostart 2000 Car Remote (-f 372.4M) | OOK_PULSE_PPM | `astrostart_2000.c` |
| ported | `atech_ws308` | Atech-WS308 temperature sensor | OOK_PULSE_RZ | `atech_ws308.c` |
| ported | `audiovox_pro_oe3b` | Audiovox PRO-OE3B Car Remote (-f 303.4M) | OOK_PULSE_PWM | `audiovox_pro_oe3b.c` |
| ported | `auriol_4ld5661` | Auriol 4-LD5661/4-LD5972/4-LD6313, Sempre 4-AH0423-4 temperature/rain sensors | OOK_PULSE_PPM | `auriol_4ld5661.c` |
| ported | `auriol_aft77b2` | Auriol AFT 77 B2 temperature sensor | OOK_PULSE_PPM | `auriol_aft77b2.c` |
| ported | `auriol_afw2a1` | Auriol AFW2A1 temperature/humidity sensor | OOK_PULSE_PPM | `auriol_afw2a1.c` |
| ported | `auriol_ahfl` | Auriol AHFL temperature/humidity sensor | OOK_PULSE_PPM | `auriol_ahfl.c` |
| ported | `auriol_hg02832` | Auriol HG02832, HG05124A-DCF, Rubicson 48957 temperature/humidity sensor | OOK_PULSE_PWM | `auriol_hg02832.c` |
| ported | `auriol_hg04641a` | Auriol HG04641A temperature station | OOK_PULSE_PPM | `auriol_hg04641a.c` |
| ported | `orion_endpoint` | Orion Endpoint from Badger Meter, GIF2014W-OSE, water meter, hopping from 904.4 Mhz to 924.6Mhz (-s 1600k) | FSK_PULSE_PCM | `badger_orion_endpoint.c` |
| ported | `orion_endpoint_2020` | Orion Endpoint from Badger Meter, GIF2020OCECNA, water meter, hopping from 904.4 Mhz to 924.6Mhz (-s 1600k) | FSK_PULSE_PCM | `badger_orion_endpoint.c` |
| ported | `badger_orion` | Badger ORION water meter, 100kbps (-f 916.45M -s 1200k) | FSK_PULSE_PCM | `badger_water.c` |
| ported | `baldr_hcs528arf` | Baldr HCS528ARF Pool Thermometer sensor | OOK_PULSE_PCM | `baldr_hcs528arf.c` |
| ported | `baldr_rain` | Baldr / RainPoint rain gauge. | OOK_PULSE_PPM | `baldr_rain.c` |
| ported | `baldr_therm` | Baldr E0666TH Thermo-Hygrometer | OOK_PULSE_PPM | `baldr_therm.c` |
| ported | `baylan_um1` | Baylan water meter with UM-1 RF module (-f 868M -s 1M) | FSK_PULSE_PCM | `baylan_um1.c` |
| ported | `blueline` | BlueLine Innovations Power Cost Monitor, Black & Decker EM100B | OOK_PULSE_PPM | `blueline.c` |
| ported | `blyss` | Blyss DC5-UK-WH | OOK_PULSE_PWM | `blyss.c` |
| ported | `bm5` | bm5-v2 12V Battery Monitor | OOK_PULSE_PWM | `bm5.c` |
| ported | `brennenstuhl_rcs_2044` | Brennenstuhl RCS 2044 | OOK_PULSE_PWM | `brennenstuhl_rcs_2044.c` |
| ported | `bresser_3ch` | Bresser Thermo-/Hygro-Sensor 3CH | OOK_PULSE_PWM | `bresser_3ch.c` |
| ported | `bresser_3ch_v0` | Bresser Thermo-/Hygro-Sensor 3CH, V0 format | OOK_PULSE_PPM | `bresser_3ch.c` |
| partial | `bresser_5in1` | Bresser Weather Center 5-in-1 | FSK_PULSE_PCM | `bresser_5in1.c` |
| partial | `bresser_6in1` | Bresser Weather Center 6-in-1, 7-in-1 indoor, soil, new 5-in-1, 3-in-1 wind gauge, Froggit WH6000, Ventus C8488A | FSK_PULSE_PCM | `bresser_6in1.c` |
| partial | `bresser_7in1` | Bresser Weather Center 7-in-1, Air Quality PM2.5/PM10 7009970, CO2 7009977, HCHO/VOC 7009978 sensors | FSK_PULSE_PCM | `bresser_7in1.c` |
| ported | `bresser_garden` | Bresser SmartHome Garden soil moisture and water timer valve (Baldr Homgar, RainPoint) | FSK_PULSE_PCM | `bresser_garden.c` |
| ported | `bresser_leakage` | Bresser water leakage | FSK_PULSE_PCM | `bresser_leakage.c` |
| ported | `bresser_lightning` | Bresser lightning | FSK_PULSE_PCM | `bresser_lightning.c` |
| ported | `bresser_st1005h` | Bresser Thermo-/Hygro-Sensor Explore Scientific ST1005H | OOK_PULSE_PPM | `bresser_st1005h.c` |
| ported | `burnhardbbq` | Burnhard BBQ thermometer | OOK_PULSE_PWM | `burnhardbbq.c` |
| ported | `calibeur_RF104` | Calibeur RF-104 Sensor | OOK_PULSE_PWM | `calibeur.c` |
| ported | `cardin` | Cardin S466-TX2 | OOK_PULSE_PWM | `cardin.c` |
| ported | `cavius` | Cavius smoke, heat and water detector | FSK_PULSE_PCM | `cavius.c` |
| ported | `cavius_door` | Cavius Door/Window sensor (-f 868.7M) | FSK_PULSE_PCM | `cavius.c` |
| ported | `ced7000` | CED7000 Shot Timer | FSK_PULSE_PCM | `ced7000.c` |
| ported | `celsia_czc1` | Celsia CZC1 Thermostat | OOK_PULSE_PCM | `celsia_czc1.c` |
| ported | `chamberlain_code` | Chamberlain / LiftMaster DIP switch remotes | OOK_PULSE_PCM | `chamberlain_code.c` |
| ported | `chamberlain_cwpirc` | Chamberlain CWPIRC PIR Sensor | FSK_PULSE_PCM | `chamberlain_cwpirc.c` |
| ported | `chrysler_car_remote` | Chrysler Car Remote (-f 315.1M -s 920k) | OOK_PULSE_PWM | `chrysler_car_remote.c` |
| ported | `chuango` | Chuango Security Technology | OOK_PULSE_PWM | `chuango.c` |
| ported | `cmr113` | Clipsal CMR113 Cent-a-meter power meter | OOK_PULSE_PIWM_DC | `cmr113.c` |
| ported | `code_alarm_frdpc2000_car_remote` | Code Alarm FRDPC2002 Car Remote | OOK_PULSE_MANCHESTER_ZEROBIT | `code_alarm_car_remote.c` |
| ported | `companion_wtr001` | Companion WTR001 Temperature Sensor | OOK_PULSE_PWM | `companion_wtr001.c` |
| ported | `compustar_1wg3r` | Compustar 1WG3R Car Remote | OOK_PULSE_PWM | `compustar_1wg3r.c` |
| ported | `continental_car_remote` | Continental KR5V2X Car Remote (-f 313.8M -s 1024k) | FSK_PULSE_MANCHESTER_ZEROBIT | `continental_car_remote.c` |
| ported | `honda_keyfob` | Honda Keyfob KR5V2X/1X (-f 433.6M -s 1024k) | FSK_PULSE_MANCHESTER_ZEROBIT | `continental_car_remote.c` |
| ported | `cotech_36_7900` | Cotech 36-7900 rain gauge | OOK_PULSE_PPM | `cotech_36_7900.c` |
| ported | `cotech_36_7959` | Cotech 36-7959, SwitchDocLabs FT020T wireless weather station with USB | OOK_PULSE_MANCHESTER_ZEROBIT | `cotech_36_7959.c` |
| unsupported | `cotech_36_9231` | Cotech 36-9231 FT020TL LoRa weather station | LORA | `cotech_36_9231.c` |
| ported | `cotech_ft0203` | Cotech FT0203/18-3676 anemometer | OOK_PULSE_MANCHESTER_ZEROBIT | `cotech_ft0203.c` |
| ported | `ctt_life_power_hybrid` | Cellular Tracking Technologies LifeTag/PowerTag/HybridTag | FSK_PULSE_PCM | `ctt_life_power_hybrid.c` |
| ported | `current_cost` | CurrentCost Current Sensor | FSK_PULSE_PCM | `current_cost.c` |
| ported | `danfoss_CFR` | Danfoss CFR Thermostat | FSK_PULSE_PCM | `danfoss.c` |
| ported | `deltadore_x3d` | DeltaDore X3D devices | FSK_PULSE_PCM | `deltadore_x3d.c` |
| ported | `dickert_pwm` | Dickert MAHS433-01 garage door remote control | OOK_PULSE_PWM | `dickert_mahs.c` |
| ported | `digitech_xc0324` | Digitech XC-0324 / AmbientWeather FT005TH temp/hum sensor | OOK_PULSE_PPM | `digitech_xc0324.c` |
| ported | `directv` | DirecTV RC66RX Remote Control | FSK_PULSE_PCM | `directv.c` |
| ported | `dish_remote_6_3` | Dish remote 6.3 | OOK_PULSE_PPM | `dish_remote_6_3.c` |
| ported | `dsc_security` | DSC Security Contact | OOK_PULSE_RZ | `dsc.c` |
| ported | `dsc_security_ws4945` | DSC Security Contact (WS4945) | OOK_PULSE_RZ | `dsc.c` |
| ported | `eberle_instat868r1` | Eberle Instat 868r1 floor heating thermostat remote | FSK_PULSE_PCM | `eberle_instat868r1.c` |
| ported | `ec3k` | Voltcraft EnergyCount 3000 (ec3k) | FSK_PULSE_PCM | `ec3k.c` |
| ported | `ecodhome` | EcoDHOME Smart Socket and MCEE Solar monitor | FSK_PULSE_PCM | `ecodhome.c` |
| ported | `ecoeye` | Eco-Eye solar PV/grid current monitor | FSK_PULSE_PCM | `ecoeye.c` |
| ported | `ecowitt` | Ecowitt Wireless Outdoor Thermometer WH53/WH0280/WH0281A | OOK_PULSE_PWM | `ecowitt.c` |
| ported | `efergy_e2_classic` | Efergy e2 classic | FSK_PULSE_PWM | `efergy_e2_classic.c` |
| ported | `efergy_optical` | Efergy Optical | FSK_PULSE_PWM | `efergy_optical.c` |
| ported | `eurochron_efth800` | Eurochron EFTH-800 temperature and humidity sensor | OOK_PULSE_PWM | `efth800.c` |
| ported | `elero` | Elero bidirectional blinds/awning remote (Silent Gliss and others) | FSK_PULSE_PCM | `elero.c` |
| ported | `elro_db286a` | Elro DB286A Doorbell | OOK_PULSE_PWM | `elro_db286a.c` |
| ported | `elsner_solexa` | Elsner Solexa 230V | FSK_PULSE_MANCHESTER_ZEROBIT | `elsner_solexa.c` |
| ported | `elster_power_meter` | Elster/Honeywell R2S/REXU power meter | FSK_PULSE_MANCHESTER_ZEROBIT | `elster_power_meter.c` |
| ported | `elster_power_meter2` | Elster/Honeywell R2S/REXU power meter, type-2 frames | FSK_PULSE_PCM | `elster_power_meter.c` |
| unsupported | `elsys_ers` | ELSYS ERS Series LoRaWAN sensors | LORA | `elsys_ers.c` |
| ported | `elv_em1000` | ELV EM 1000 | OOK_PULSE_PPM | `elv.c` |
| ported | `elv_ws2000` | ELV WS 2000 | OOK_PULSE_PWM | `elv.c` |
| ported | `emax` | Emax W6, rebrand Altronics x7063/4/x7064A, Optex 990040/50/51, Orium 13093/13123, Infactory FWS-1200, Newentor Q9, Otio 810025, Protmex PT3390A, Jula Marquant 014331/32, TechniSat IMETEO X6 76-4924-00, Weather Station or temperature/humidity sensor | FSK_PULSE_PCM | `emax.c` |
| ported | `emontx` | emonTx OpenEnergyMonitor | FSK_PULSE_PCM | `emontx.c` |
| ported | `emos_e6016` | EMOS E6016 weatherstation with DCF77, EMOS E6018 temperature/humidity sensor | OOK_PULSE_PWM | `emos_e6016.c` |
| ported | `emos_e6016_rain` | EMOS E6016 rain gauge | OOK_PULSE_PWM | `emos_e6016_rain.c` |
| ported | `en2058` | EN2058 four probe temperature sensor | FSK_PULSE_PCM | `en2058.c` |
| ported | `enocean_erp1` | EnOcean ERP1 | OOK_PULSE_PCM | `enocean_erp1.c` |
| ported | `ert_idm` | ERT Interval Data Message (IDM) | OOK_PULSE_MANCHESTER_ZEROBIT | `ert_idm.c` |
| ported | `ert_netidm` | ERT Interval Data Message (IDM) for Net Meters | OOK_PULSE_MANCHESTER_ZEROBIT | `ert_idm.c` |
| ported | `ert_scm` | ERT Standard Consumption Message (SCM) | OOK_PULSE_MANCHESTER_ZEROBIT | `ert_scm.c` |
| ported | `esa_energy` | ESA1000 / ESA2000 Energy Monitor, GIRA Wetterstation | OOK_PULSE_MANCHESTER_ZEROBIT | `esa.c` |
| ported | `esic_emt7110` | ESIC EMT7110 power meter | FSK_PULSE_PCM | `esic_emt7110.c` |
| ported | `esperanza_ews` | Esperanza EWS | OOK_PULSE_PPM | `esperanza_ews.c` |
| ported | `esun_en2053` | Esun EN2053 two-channel BBQ thermometer | OOK_PULSE_PPM | `esun_en2053.c` |
| ported | `eurochron` | Eurochron temperature and humidity sensor | OOK_PULSE_PPM | `eurochron.c` |
| ported | `feron` | Feron LED light remotes | OOK_PULSE_PWM | `feron.c` |
| partial | `fineoffset_WH2` | Fine Offset Electronics, WH2, WH5, Telldus Temperature/Humidity/Rain Sensor | OOK_PULSE_PWM | `fineoffset.c` |
| ported | `fineoffset_wh5rb` | Agimex Rosenborg 66796 (collides with Fine Offset Electronics WH5) Temperature/Humidity Sensor | OOK_PULSE_PWM | `fineoffset.c` |
| partial | `fineoffset_WH25` | Fine Offset Electronics, WH25, WH32, WH32B, WN32B, WH24, WH65, WS69, HP1000, Misol WS2320 Temperature/Humidity/Pressure Sensor | FSK_PULSE_PCM | `fineoffset.c` |
| partial | `fineoffset_WH51` | Fine Offset Electronics/Ecowitt WH51, WN31, SwitchDoc Labs SM23 Soil Moisture Sensor | FSK_PULSE_PCM | `fineoffset.c` |
| partial | `fineoffset_WH0530` | Fine Offset Electronics, WH0530 Temperature/Rain Sensor | OOK_PULSE_PWM | `fineoffset.c` |
| ported | `fineoffset_wh1050` | Fine Offset WH1050 Weather Station | OOK_PULSE_PWM | `fineoffset_wh1050.c` |
| ported | `tfa_303151` | TFA 30.3151 Weather Station | FSK_PULSE_PCM | `fineoffset_wh1050.c` |
| ported | `fineoffset_wh1080` | Fine Offset Electronics WH1080/WH3080 Weather Station | OOK_PULSE_PWM | `fineoffset_wh1080.c` |
| ported | `fineoffset_wh1080_fsk` | Fine Offset Electronics WH1080/WH3080 Weather Station (FSK) | FSK_PULSE_PCM | `fineoffset_wh1080.c` |
| ported | `fineoffset_wh31l` | Ambient Weather WH31L (FineOffset WH57) Lightning-Strike sensor | FSK_PULSE_PCM | `fineoffset_wh31l.c` |
| ported | `fineoffset_wh43` | Fine Offset Electronics WH43 air quality sensor | FSK_PULSE_PCM | `fineoffset_wh43.c` |
| ported | `fineoffset_wh45` | Fine Offset Electronics WH45 air quality sensor | FSK_PULSE_PCM | `fineoffset_wh45.c` |
| ported | `fineoffset_wh46` | Fine Offset Electronics WH46 air quality sensor | FSK_PULSE_PCM | `fineoffset_wh46.c` |
| ported | `fineoffset_wh52` | Fine Offset Electronics / Ecowitt WH52 Soil Moisture/Temperature/EC Sensor | FSK_PULSE_PCM | `fineoffset_wh52.c` |
| ported | `fineoffset_wh55` | Fine Offset / Ecowitt WH55 water leak sensor | FSK_PULSE_PCM | `fineoffset_wh55.c` |
| ported | `fineoffset_wn34` | Fine Offset Electronics WN34S/L/D, WN38 and Froggit DP150/D35 temperature sensor | FSK_PULSE_PCM | `fineoffset_wn34.c` |
| ported | `fineoffset_ws80` | Fine Offset Electronics WS80 weather station | FSK_PULSE_PCM | `fineoffset_ws80.c` |
| ported | `fineoffset_ws85` | Fine Offset Electronics WS85 weather station | FSK_PULSE_PCM | `fineoffset_ws85.c` |
| ported | `fineoffset_ws90` | Fine Offset Electronics WS90 weather station | FSK_PULSE_PCM | `fineoffset_ws90.c` |
| unsupported | `flex_decoder` | General purpose decoder | ? | `flex.c` |
| ported | `florabest` | Florabest FB-TH-1 BBQ Thermometer | OOK_PULSE_PPM | `florabest.c` |
| ported | `flowis` | Flowis flow meters | FSK_PULSE_PCM | `flowis.c` |
| ported | `fordremote` | Ford Car Key | OOK_PULSE_DMC | `fordremote.c` |
| ported | `forever_young_rth11` | Forever Young RTH11 temperature and humidity sensor | FSK_PULSE_PCM | `forever_young_rth11.c` |
| ported | `fs20` | FS20 / FHT | OOK_PULSE_PWM | `fs20.c` |
| ported | `fsl_scoreboard` | FSL Cricket Scoreboard Controller | FSK_PULSE_PCM | `fsl_scoreboard.c` |
| ported | `ft004b` | FT-004-B Temperature Sensor | OOK_PULSE_PPM | `ft004b.c` |
| ported | `funkbus_remote` | Funkbus / Instafunk (Berker, Gira, Jung) | OOK_PULSE_DMC | `funkbus.c` |
| ported | `gangqi` | GangQi alarm system remotes | OOK_PULSE_PWM | `gangqi.c` |
| ported | `gasmate_ba1008` | Gasmate BA1008 meat thermometer | OOK_PULSE_PPM | `gasmate_ba1008.c` |
| ported | `ge_coloreffects` | GE Color Effects | FSK_PULSE_PCM | `ge_coloreffects.c` |
| ported | `geevon_tx16` | Geevon TX16-3 outdoor sensor | OOK_PULSE_PWM | `geevon.c` |
| ported | `geevon_tx19` | Geevon TX19-1 outdoor sensor | OOK_PULSE_PWM | `geevon_tx19.c` |
| ported | `generic_motion` | Generic wireless motion sensor | OOK_PULSE_PWM | `generic_motion.c` |
| ported | `generic_remote` | Generic Remote SC226x EV1527 | OOK_PULSE_PWM | `generic_remote.c` |
| ported | `generic_temperature_sensor` | Generic temperature sensor 1 | OOK_PULSE_PPM | `generic_temperature_sensor.c` |
| ported | `geo_minim` | GEO minim+ energy monitor | FSK_PULSE_PCM | `geo_minim.c` |
| ported | `gm_car_remote` | GM ABO1502T Car Remote (-f 314.9M) | OOK_PULSE_PPM | `gm_car_remote.c` |
| ported | `govee` | Govee Water Leak Detector H5054, Door Contact Sensor B5023 | OOK_PULSE_PWM | `govee.c` |
| ported | `govee_h5054` | Govee Water Leak Detector H5054 | OOK_PULSE_PWM | `govee.c` |
| ported | `govee_h5059` | Govee Water Leak Detector H5059 | FSK_PULSE_PCM | `govee_h5059.c` |
| ported | `govee_h5112` | Govee H5112 Dual-Probe Thermometer | FSK_PULSE_PCM | `govee_h5112.c` |
| ported | `govee_h5310` | Govee Pool/Spa Thermometer H5310 | FSK_PULSE_PCM | `govee_h5310.c` |
| ported | `gridstream96` | Landis & Gyr Gridstream Power Meters 9.6k | FSK_PULSE_PCM | `gridstream.c` |
| ported | `gridstream192` | Landis & Gyr Gridstream Power Meters 19.2k | FSK_PULSE_PCM | `gridstream.c` |
| ported | `gridstream384` | Landis & Gyr Gridstream Power Meters 38.4k | FSK_PULSE_PCM | `gridstream.c` |
| ported | `grill_thermometer` | RF-T0912 Grill Thermometer | OOK_PULSE_PWM | `grill_thermometer.c` |
| ported | `gt_tmbbq05` | Globaltronics QUIGG GT-TMBBQ-05 | OOK_PULSE_PPM | `gt_tmbbq05.c` |
| ported | `gt_wt_02` | Globaltronics GT-WT-02 Sensor | OOK_PULSE_PPM | `gt_wt_02.c` |
| ported | `gt_wt_03` | Globaltronics GT-WT-03 Sensor | OOK_PULSE_PWM | `gt_wt_03.c` |
| ported | `hanwell_ml4000` | Hanwell ML/RL4000-series Radiologger temperature/humidity sensor | FSK_PULSE_PWM | `hanwell_ml4000.c` |
| ported | `hcs200` | Microchip HCS200/HCS300 KeeLoq Hopping Encoder based remotes | OOK_PULSE_PWM | `hcs200.c` |
| ported | `hcs200_fsk` | Microchip HCS200/HCS300 KeeLoq Hopping Encoder based remotes (FSK) | FSK_PULSE_PWM | `hcs200.c` |
| ported | `hcs361_txwak_0_bsel_0` | Microchip HCS361 KeeLoq Hopping Encoder based remotes (-f 315.1M) (Sync, 833 bit/s) | OOK_PULSE_PWM | `hcs361.c` |
| ported | `hcs361_txwak_0_bsel_1` | Microchip HCS361 KeeLoq Hopping Encoder based remotes (-f 315.1M) (Sync, 1667 bit/s) | OOK_PULSE_PWM | `hcs361.c` |
| ported | `hcs361_txwak_1_bsel_0` | Microchip HCS361 KeeLoq Hopping Encoder based remotes (-f 315.1M) (No Sync, 833 bit/s) | OOK_PULSE_PWM | `hcs361.c` |
| ported | `hcs361_txwak_1_bsel_1` | Microchip HCS361 KeeLoq Hopping Encoder based remotes (-f 315.1M) (No Sync, 1667 bit/s) | OOK_PULSE_PWM | `hcs361.c` |
| ported | `hcs361_vpwm_1_bsel_0` | Microchip HCS361 KeeLoq Hopping Encoder based remotes (-f 315.1M) (PIWM, 2500 bit/s) | OOK_PULSE_PIWM_DC | `hcs361.c` |
| ported | `hcs361_vpwm_1_bsel_1` | Microchip HCS361 KeeLoq Hopping Encoder based remotes (-f 315.1M) (PIWM, 5000 bit/s) | OOK_PULSE_PIWM_DC | `hcs361.c` |
| ported | `hcs362_pwm` | Microchip HCS362 KeeLoq PWM | OOK_PULSE_PWM | `hcs362.c` |
| ported | `hcs362_mc` | Microchip HCS362 KeeLoq MC | OOK_PULSE_PCM | `hcs362.c` |
| ported | `hideki_ts04` | HIDEKI TS04 Temperature, Humidity, Wind and Rain Sensor | OOK_PULSE_DMC | `hideki.c` |
| ported | `hollarm` | Hollarm alarm system remotes | OOK_PULSE_PPM | `hollarm.c` |
| ported | `holman_ws5029pcm` | AOK Weather Station rebrand Holman Industries iWeather WS5029, Conrad AOK-5056, Optex 990018 | FSK_PULSE_PCM | `holman_ws5029.c` |
| ported | `holman_ws5029pwm` | Holman Industries iWeather WS5029 weather station (older PWM) | FSK_PULSE_PWM | `holman_ws5029.c` |
| ported | `holman_ws5029pwm_ook` | Holman Industries iWeather WS5029 weather station (older PWM, OOK), BIOWIN 270208 | OOK_PULSE_PWM | `holman_ws5029.c` |
| ported | `homelead_hg9901` | Homelead HG9901 (Geevon, Dr.Meter, Royal Gardineer) soil moisture/temp/light level sensor | OOK_PULSE_PWM | `homelead_hg9901.c` |
| ported | `hondaremote` | Honda Car Key | FSK_PULSE_PWM | `hondaremote.c` |
| ported | `honeywell` | Honeywell Door/Window Sensor, 2Gig DW10/DW11, RE208 repeater | OOK_PULSE_PCM | `honeywell.c` |
| ported | `honeywell_cm921` | Honeywell CM921 Wireless Programmable Room Thermostat | FSK_PULSE_PCM | `honeywell_cm921.c` |
| ported | `honeywell_wdb` | Honeywell ActivLink, Wireless Doorbell | OOK_PULSE_PWM | `honeywell_wdb.c` |
| ported | `honeywell_wdb_fsk` | Honeywell ActivLink, Wireless Doorbell (FSK) | FSK_PULSE_PWM | `honeywell_wdb.c` |
| ported | `ht680` | HT680 Remote control | OOK_PULSE_PWM | `ht680.c` |
| ported | `ibis_beacon` | IBIS beacon | OOK_PULSE_MANCHESTER_ZEROBIT | `ibis_beacon.c` |
| ported | `ido` | iDo 117/111 gate remotes | OOK_PULSE_PPM | `ido.c` |
| ported | `ikea_sparsnas` | IKEA Sparsnas Energy Meter Monitor | FSK_PULSE_PCM | `ikea_sparsnas.c` |
| ported | `infactory` | inFactory, nor-tec, FreeTec NC-3982-913 temperature humidity sensor | OOK_PULSE_PPM | `infactory.c` |
| ported | `inkbird_ith20r` | Inkbird ITH-20R temperature humidity sensor | FSK_PULSE_PCM | `inkbird_ith20r.c` |
| ported | `kw9015b` | Inovalley kw9015b, TFA Dostmann 30.3161 (Rain and temperature sensor) | OOK_PULSE_PPM | `inovalley-kw9015b.c` |
| ported | `insteon` | Insteon | FSK_PULSE_PCM | `insteon.c` |
| ported | `interlogix` | Interlogix GE UTC Security Devices | OOK_PULSE_PPM | `interlogix.c` |
| ported | `intertechno` | Intertechno 433 | OOK_PULSE_PPM | `intertechno.c` |
| ported | `jasco` | Jasco/GE Choice Alert Security Devices | OOK_PULSE_PCM | `jasco.c` |
| ported | `kedsum` | Kedsum Temperature & Humidity Sensor, Pearl NC-7415 | OOK_PULSE_PPM | `kedsum.c` |
| ported | `kerui` | Kerui PIR / Contact Sensor | OOK_PULSE_PWM | `kerui.c` |
| ported | `kidde_smoke` | Kidde RF-SM-DC wireless-interconnect smoke alarm | OOK_PULSE_PCM | `kidde_smoke.c` |
| ported | `kinggates_stylo4k` | King Gates Stylo 4k gate remotes | OOK_PULSE_PWM | `kinggates.c` |
| ported | `klimalogg` | Klimalogg | OOK_PULSE_NRZS | `klimalogg.c` |
| ported | `lacrossetx` | LaCrosse TX Temperature / Humidity Sensor, TX5U rain gauge | OOK_PULSE_PWM | `lacrosse.c` |
| ported | `lacrosse_breezepro` | LaCrosse Technology View LTV-WSDTH01 Breeze Pro Wind Sensor | FSK_PULSE_PCM | `lacrosse_breezepro.c` |
| ported | `lacrosse_r1` | LaCrosse Technology View LTV-R1, LTV-R3 Rainfall Gauge, LTV-W1/W2 Wind Sensor | FSK_PULSE_PCM | `lacrosse_r1.c` |
| ported | `lacrosse_th3` | LaCrosse Technology View LTV-TH Thermo/Hygro Sensor | FSK_PULSE_PCM | `lacrosse_th3.c` |
| ported | `lacrosse_tx141x` | LaCrosse TX141-Bv2, TX141TH-Bv2, TX141-Bv3, TX141W, TX145wsdth, (TFA, ORIA) sensor | OOK_PULSE_PWM | `lacrosse_tx141x.c` |
| ported | `lacrosse_tx22uit` | LaCrosse Technology TX22U-IT | FSK_PULSE_PCM | `lacrosse_tx22uit.c` |
| ported | `lacrosse_tx22uit_ook` | LaCrosse Technology TX22U-IT (OOK) | OOK_PULSE_PCM | `lacrosse_tx22uit.c` |
| ported | `lacrosse_tx31u` | LaCrosse TX31U-IT, The Weather Channel WS-1910TWC-IT | FSK_PULSE_PCM | `lacrosse_tx31u.c` |
| ported | `lacrosse_tx34` | LaCrosse TX34-IT rain gauge | FSK_PULSE_PCM | `lacrosse_tx34.c` |
| ported | `lacrosse_tx29` | LaCrosse TX29IT, TFA Dostmann 30.3159.IT Temperature sensor | FSK_PULSE_PCM | `lacrosse_tx35.c` |
| ported | `lacrosse_tx35` | LaCrosse TX35DTH-IT, TFA Dostmann 30.3155 Temperature/Humidity sensor | FSK_PULSE_PCM | `lacrosse_tx35.c` |
| ported | `lacrosse_wr1` | LaCrosse Technology View LTV-WR1 Multi Sensor | FSK_PULSE_PCM | `lacrosse_wr1.c` |
| ported | `lacrosse_ws6868_tx232th` | LaCrosse WS6868 TX232TH-LCD temperature/humidity sensor | FSK_PULSE_PCM | `lacrosse_ws6868.c` |
| ported | `lacrosse_ws6868_tx231rw` | LaCrosse WS6868 TX231RW wind/rain sensor | FSK_PULSE_PCM | `lacrosse_ws6868.c` |
| ported | `lacrosse_ws7000` | LaCrosse/ELV/Conrad WS7000/WS2500 weather sensors | OOK_PULSE_PWM | `lacrosse_ws7000.c` |
| ported | `lacrossews` | LaCrosse WS-2310 / WS-3600 Weather Station | OOK_PULSE_PWM | `lacrossews.c` |
| ported | `lightwave_rf` | LightwaveRF | OOK_PULSE_PPM | `lightwave_rf.c` |
| unsupported | `lorawan` | LoRaWAN 1.0.x generic MAC frame | LORA | `lorawan.c` |
| ported | `m_bus_mode_c_t` | Wireless M-Bus, Mode C&T, 100kbps (-f 868.95M -s 1200k) | FSK_PULSE_PCM | `m_bus.c` |
| ported | `m_bus_mode_c_t_downlink` | Wireless M-Bus, Mode T, 32.768kbps (-f 868.3M -s 1000k) | FSK_PULSE_PCM | `m_bus.c` |
| ported | `m_bus_mode_s` | Wireless M-Bus, Mode S, 32.768kbps (-f 868.3M -s 1000k) | FSK_PULSE_PCM | `m_bus.c` |
| ported | `m_bus_mode_r` | Wireless M-Bus, Mode R, 4.8kbps (-f 868.33M) | FSK_PULSE_MANCHESTER_ZEROBIT | `m_bus.c` |
| ported | `m_bus_mode_f` | Wireless M-Bus, Mode F, 2.4kbps | FSK_PULSE_PCM | `m_bus.c` |
| ported | `radian` | RADIAN/RADIAN0 meter | FSK_PULSE_PCM | `m_bus.c` |
| ported | `malibu_surfband` | Malibu Boats Surf Band remote | FSK_PULSE_PCM | `malibu_surfband.c` |
| ported | `markisol` | Markisol, E-Motion, BOFU, Rollerhouse, BF-30x, BF-415 curtain remote | OOK_PULSE_PWM | `markisol.c` |
| ported | `marlec_solar` | Marlec Solar iBoost+ sensors | FSK_PULSE_PCM | `marlec_solar.c` |
| ported | `martec_mplcd` | Martec MPLCD Ceiling Fan Remote | OOK_PULSE_PWM | `martec_mplcd.c` |
| ported | `maverick_et73` | Maverick ET73 | OOK_PULSE_PPM | `maverick_et73.c` |
| ported | `maverick_et73x` | Maverick ET-732/733 BBQ Sensor | OOK_PULSE_MANCHESTER_ZEROBIT | `maverick_et73x.c` |
| ported | `maverick_xr30` | Maverick XR-30 BBQ Sensor | FSK_PULSE_PCM | `maverick_xr30.c` |
| ported | `maverick_xr50` | Maverick XR-50 BBQ Sensor | FSK_PULSE_PCM | `maverick_xr50.c` |
| ported | `mcpower_kinetic` | McPower Kinetic battery-less wall switch | FSK_PULSE_PCM | `mcpower_kinetic.c` |
| ported | `mebus433` | Mebus 433 | OOK_PULSE_PPM | `mebus.c` |
| ported | `megacode` | Linear Megacode Garage/Gate Remotes | OOK_PULSE_PCM | `megacode.c` |
| ported | `six_sc_two_car_remote` | MIC 6SC2 Car Remote (-f 315.1M) | OOK_PULSE_MANCHESTER_ZEROBIT | `mic6sc2_car_remote.c` |
| ported | `missil_ml0757` | Missil ML0757 weather station | OOK_PULSE_PPM | `missil_ml0757.c` |
| ported | `mueller_hotrod` | Mueller Hot Rod water meter | FSK_PULSE_PCM | `mueller_hotrod.c` |
| ported | `neptune_r900` | Neptune R900 flow meters | OOK_PULSE_PCM | `neptune_r900.c` |
| ported | `neptune_r900bcd` | Neptune R900 BCD flow meters | OOK_PULSE_PCM | `neptune_r900.c` |
| ported | `netatmo_thw` | NetAtmo temp/hum and wind sensors | FSK_PULSE_PCM | `netatmo_thw.c` |
| unsupported | `new_template` | Template decoder | OOK_PULSE_PPM | `new_template.c` |
| ported | `newkaku` | KlikAanKlikUit Wireless Switch | OOK_PULSE_PPM | `newkaku.c` |
| ported | `nexa` | Nexa | OOK_PULSE_PPM | `nexa.c` |
| ported | `nexus` | Nexus, FreeTec NC-7345, NX-3980, Solight TE82S, TFA 30.3209 temperature/humidity sensor | OOK_PULSE_PPM | `nexus.c` |
| ported | `nexus_sauna` | Nexus, CRX, Prego sauna temperature sensor | OOK_PULSE_PPM | `nexus.c` |
| ported | `nice_flor_s` | Nice Flor-s remote control for gates | OOK_PULSE_PWM | `nice_flor_s.c` |
| ported | `nidec_car_remote` | Nidec Car Remote (-f 313.8M -s 1024k) | FSK_PULSE_PWM | `nidec_car_remote.c` |
| ported | `norgo` | Norgo NGE101 | OOK_PULSE_DMC | `norgo.c` |
| ported | `oil_smart` | Oil Ultrasonic SMART FSK | FSK_PULSE_PCM | `oil_smart.c` |
| ported | `oil_standard` | Oil Ultrasonic STANDARD FSK | FSK_PULSE_PCM | `oil_standard.c` |
| ported | `oil_standard_ask` | Oil Ultrasonic STANDARD ASK | OOK_PULSE_PCM | `oil_standard.c` |
| ported | `oil_watchman` | Watchman Sonic / Apollo Ultrasonic / Beckett Rocket oil tank monitor | FSK_PULSE_PCM | `oil_watchman.c` |
| ported | `oil_watchman_advanced` | Watchman Sonic Advanced / Plus, Tekelek | FSK_PULSE_PCM | `oil_watchman_advanced.c` |
| ported | `olympia_9571` | Olympia Protect 9571 alarm system sensors | FSK_PULSE_PCM | `olympia_9571.c` |
| ported | `omni` | Custom Omni Multisensor | OOK_PULSE_PWM | `omni.c` |
| ported | `opel_mokka` | Opel Mokka Car Key | FSK_PULSE_MANCHESTER_ZEROBIT | `opel_mokka.c` |
| ported | `opus_xt300` | Opus/Imagintronix XT300 Soil Moisture | OOK_PULSE_PWM | `opus_xt300.c` |
| ported | `oregon_scientific` | Oregon Scientific Weather Sensor | OOK_PULSE_MANCHESTER_ZEROBIT | `oregon_scientific.c` |
| ported | `oregon_scientific_sl109h` | Oregon Scientific SL109H Remote Thermal Hygro Sensor | OOK_PULSE_PPM | `oregon_scientific_sl109h.c` |
| ported | `oregon_scientific_v1` | OSv1 Temperature Sensor | OOK_PULSE_PWM_OSV1 | `oregon_scientific_v1.c` |
| ported | `oregon_scientific_wmr500` | Oregon Scientific WMR500 weather station | FSK_PULSE_PCM | `oregon_scientific_wmr500.c` |
| ported | `oria_wa150km` | Oria WA150KM freezer and fridge thermometer | OOK_PULSE_PCM | `oria_wa150km.c` |
| ported | `paradox_magellan` | Paradox Magellan security sensors | OOK_PULSE_PWM | `paradox_magellan.c` |
| ported | `philips_aj3650` | Philips outdoor temperature sensor (type AJ3650) | OOK_PULSE_PWM | `philips_aj3650.c` |
| ported | `philips_aj7010` | Philips outdoor temperature sensor (type AJ7010) | OOK_PULSE_PWM | `philips_aj7010.c` |
| ported | `power_smart` | Power Smart blind remotes | OOK_PULSE_PCM | `power_smart.c` |
| ported | `proflame2` | SmartFire Proflame 2 remote control | OOK_PULSE_PCM | `proflame2.c` |
| ported | `prologue` | Prologue, FreeTec NC-7104, NC-7159-675 temperature sensor | OOK_PULSE_PPM | `prologue.c` |
| ported | `proove` | Proove / Nexa / KlikAanKlikUit Wireless Switch | OOK_PULSE_PPM | `proove.c` |
| ported | `quhwa` | Quhwa | OOK_PULSE_PWM | `quhwa.c` |
| ported | `quinetic` | Quinetic | FSK_PULSE_PCM | `quinetic.c` |
| ported | `radiohead_ask` | Radiohead ASK | OOK_PULSE_PCM | `radiohead_ask.c` |
| ported | `sensible_living` | Sensible Living Mini-Plant Moisture Sensor | OOK_PULSE_PCM | `radiohead_ask.c` |
| ported | `rainpoint` | RainPoint soil temperature and moisture sensor | OOK_PULSE_PCM | `rainpoint.c` |
| ported | `rainpoint_hcs012arf` | RainPoint HCS012ARF Rain Gauge sensor | OOK_PULSE_PCM | `rainpoint_hcs012arf.c` |
| ported | `regency_fan` | Regency Ceiling Fan Remote (-f 303.75M to 303.96M) | OOK_PULSE_PWM | `regency_fan.c` |
| ported | `revolt_nc5462` | Revolt NC-5642 Energy Meter | OOK_PULSE_PWM | `revolt_nc5462.c` |
| ported | `revolt_zx7717` | Revolt ZX-7717 power meter | OOK_PULSE_MANCHESTER_ZEROBIT | `revolt_zx7717.c` |
| ported | `rfm69_lowpowerlab_moteino` | RFM69 LowPowerLab Moteino board (-s 1000k) | FSK_PULSE_PCM | `rfm69_lowpowerlab_moteino.c` |
| ported | `rftech` | RF-tech | OOK_PULSE_PPM | `rftech.c` |
| ported | `rfxmeter` | RfxMeter, RFXPwr | OOK_PULSE_PPM | `rfxmeter.c` |
| ported | `risco_agility` | Risco 2 Way Agility protocol, Risco PIR/PET Sensor RWX95P | OOK_PULSE_PCM | `risco_agility.c` |
| ported | `rojaflex` | RojaFlex shutter and remote devices | FSK_PULSE_PCM | `rojaflex.c` |
| ported | `rosstech_dcu706` | Rosstech Digital Control Unit DCU-706/Sundance/Jacuzzi | OOK_PULSE_PCM | `rosstech_dcu706.c` |
| ported | `rubicson` | Rubicson, TFA 30.3197 or InFactory PT-310 Temperature Sensor | OOK_PULSE_PPM | `rubicson.c` |
| ported | `rubicson_48659` | Rubicson 48659 Thermometer | OOK_PULSE_PPM | `rubicson_48659.c` |
| ported | `rubicson_pool_48942` | Rubicson Pool Thermometer 48942 | OOK_PULSE_PWM | `rubicson_pool_48942.c` |
| ported | `s3318p` | Conrad S3318P, FreeTec NC-5849-913 temperature humidity sensor, ORIA WA50 ST389 temperature sensor | OOK_PULSE_PPM | `s3318p.c` |
| ported | `sainlogic_sa8` | Sainlogic SA8, Gevanti SA8 Weather Station | OOK_PULSE_PCM | `sainlogic_sa8.c` |
| ported | `schou_72543_rain` | Schou 72543 Day Rain Gauge, Motonet MTX Rain, MarQuant Rain Gauge, TFA Dostmann 30.3252.01/47.3006.01 Rain Gauge and Thermometer, ADE WS1907 | OOK_PULSE_PWM | `schou_72543_rain.c` |
| ported | `schraeder` | Schrader TPMS | OOK_PULSE_MANCHESTER_ZEROBIT | `schraeder.c` |
| ported | `schrader_EG53MA4` | Schrader TPMS EG53MA4, Saab, Opel, Vauxhall, Chevrolet | OOK_PULSE_MANCHESTER_ZEROBIT | `schraeder.c` |
| ported | `schrader_SMD3MA4` | Schrader TPMS SMD3MA4 (Subaru) | OOK_PULSE_PCM | `schraeder.c` |
| ported | `schrader_NIS315G3` | Schrader TPMS MRXNIS315G3, 3039 (Infiniti, Nissan, Renault), aka Redi-Sensor SE10001HP/SE10001HPR | OOK_PULSE_PCM | `schraeder.c` |
| ported | `schrader_MRXBC5A4` | Schrader TPMS MRXBC5A4 (BMW) | OOK_PULSE_MANCHESTER_ZEROBIT | `schraeder.c` |
| ported | `scmplus` | Standard Consumption Message Plus (SCMplus) | OOK_PULSE_MANCHESTER_ZEROBIT | `scmplus.c` |
| ported | `secplus_v1` | Security+ (Keyfob) | OOK_PULSE_PCM | `secplus_v1.c` |
| ported | `secplus_v2` | Security+ 2.0 (Keyfob) | OOK_PULSE_PCM | `secplus_v2.c` |
| ported | `sharp_spc775` | Sharp SPC775 weather station | FSK_PULSE_PWM | `sharp_spc775.c` |
| ported | `shenzhen_wale_wl_th6r` | Shenzhen Wale WL-TH6R Temperature & Humidity Sensor | OOK_PULSE_PWM | `shenzhen_wale_wl_th6r.c` |
| ported | `siemens_5wy72xx_car_remote` | Siemens 5WY72XX Car Remote (-f 315.1M) | OOK_PULSE_MANCHESTER_ZEROBIT | `siemens_5wy72xx.c` |
| ported | `silver_spring_mesh` | Silver Spring Networks mesh endpoint (-s 1600k) | FSK_PULSE_PCM | `silver_spring_mesh.c` |
| ported | `silvercrest` | Silvercrest Remote Control | OOK_PULSE_PWM | `silvercrest.c` |
| ported | `ss_sensor` | SimpliSafe Home Security System (May require disabling automatic gain for KeyPad decodes) | OOK_PULSE_PIWM_DC | `simplisafe.c` |
| ported | `simplisafe_gen3` | SimpliSafe Gen 3 Home Security System | FSK_PULSE_PCM | `simplisafe_gen3.c` |
| ported | `smoke_gs558` | Wireless Smoke and Heat Detector GS 558 | OOK_PULSE_PWM | `smoke_gs558.c` |
| ported | `solight_te44` | Solight TE44/TE66, EMOS E0107T, NX-6876-917 | OOK_PULSE_PPM | `solight_te44.c` |
| ported | `somfy_iohc` | Somfy io-homecontrol | FSK_PULSE_PCM | `somfy_iohc.c` |
| ported | `somfy_rts` | Somfy RTS | OOK_PULSE_PCM | `somfy_rts.c` |
| ported | `springfield` | Springfield Temperature and Soil Moisture | OOK_PULSE_PPM | `springfield.c` |
| ported | `srsmith_pool_srs_2c_tx` | SRSmith Pool Light Remote Control SRS-2C-TX (-f 915M) | FSK_PULSE_PCM | `srsmith_pool_srs_2c_tx.c` |
| ported | `steelmate` | Steelmate TPMS | FSK_PULSE_MANCHESTER_ZEROBIT | `steelmate.c` |
| ported | `telldus_ft0385r` | Telldus weather station FT0385R sensors | OOK_PULSE_MANCHESTER_ZEROBIT | `telldus_ft0385r.c` |
| ported | `tfa_14_1504_v2` | TFA Dostmann 14.1504.V2 Radio-controlled grill and meat thermometer | FSK_PULSE_PCM | `tfa_14_1504_v2.c` |
| ported | `tfa_303196` | TFA Dostmann 30.3196 T/H outdoor sensor | FSK_PULSE_MANCHESTER_ZEROBIT | `tfa_30_3196.c` |
| ported | `tfa_30_3221` | TFA Dostmann 30.3221.02 T/H Outdoor Sensor (also 30.3249.02) | OOK_PULSE_PWM | `tfa_30_3221.c` |
| ported | `tfa_30_3307` | TFA 30.3307.02 Wind sensor | OOK_PULSE_RZI | `tfa_30_3307.c` |
| ported | `tfa_30_390x` | TFA Dostmann 30.390X T/H sensors series | FSK_PULSE_PCM | `tfa_30_390x.c` |
| ported | `tfa_drop_303233` | TFA Drop Rain Gauge 30.3233.01 | OOK_PULSE_PWM | `tfa_drop_30.3233.c` |
| ported | `tfa_marbella` | TFA Marbella Pool Thermometer | FSK_PULSE_PCM | `tfa_marbella.c` |
| ported | `tfa_pool_thermometer` | TFA pool temperature sensor | OOK_PULSE_PPM | `tfa_pool_thermometer.c` |
| ported | `tfa_twin_plus_303049` | TFA-Twin-Plus-30.3049, Conrad KW9010, Ea2 BL999 | OOK_PULSE_PPM | `tfa_twin_plus_30.3049.c` |
| ported | `thermopro_tp11` | Thermopro TP11 Thermometer | OOK_PULSE_PPM | `thermopro_tp11.c` |
| ported | `thermopro_tp12` | ThermoPro TP08/TP12/TP20 thermometer | OOK_PULSE_PPM | `thermopro_tp12.c` |
| ported | `thermopro_tp211b` | ThermoPro TP211B Thermometer | FSK_PULSE_PCM | `thermopro_tp211b.c` |
| ported | `thermopro_tp28b` | ThermoPro TP28b Super Long Range Wireless Meat Thermometer for Smoker BBQ Grill | FSK_PULSE_PCM | `thermopro_tp28b.c` |
| ported | `thermopro_tp828b` | ThermoPro Meat Thermometers, TP828B 2 probes with Temp, BBQ Target LO and HI | FSK_PULSE_PCM | `thermopro_tp82xb.c` |
| ported | `thermopro_tp829b` | ThermoPro Meat Thermometers, TP829B 4 probes with temp only | FSK_PULSE_PCM | `thermopro_tp82xb.c` |
| ported | `thermopro_tp86xb` | ThermoPro TempSpike XR TP862b / TP863b Wireless Dual-Probe Meat Thermometer | FSK_PULSE_PCM | `thermopro_tp86xb.c` |
| ported | `thermopro_tx2` | ThermoPro-TX2 temperature sensor | OOK_PULSE_PPM | `thermopro_tx2.c` |
| ported | `thermopro_tx2c` | ThermoPro TX-2C, TX-2B Thermometer and Humidity sensor | OOK_PULSE_PPM | `thermopro_tx2c.c` |
| ported | `thermopro_tx7b` | ThermoPro TX-7B Outdoor Thermometer Hygrometer | FSK_PULSE_PCM | `thermopro_tx7b.c` |
| ported | `thermor` | Thermor DG950 weather station | OOK_PULSE_PWM | `thermor.c` |
| ported | `thermor_a6n_132tx` | Thermor A6N 132TX temperature sensor | OOK_PULSE_PPM | `thermor_a6n_132tx.c` |
| ported | `tpms_abarth124` | Abarth 124 Spider and Shenzhen EGQ Q85 TPMS | FSK_PULSE_PCM | `tpms_abarth124.c` |
| ported | `tpms_airpuxem` | Airpuxem TPMS TYH11_EU6_ZQ | FSK_PULSE_PCM | `tpms_airpuxem.c` |
| ported | `tpms_ave` | AVE TPMS | FSK_PULSE_PCM | `tpms_ave.c` |
| ported | `tpms_bmw` | BMW Gen4-Gen5 TPMS and Audi TPMS Pressure Alert, multi-brand HUF/Beru, Continental, Schrader/Sensata, Audi | FSK_PULSE_PCM | `tpms_bmw.c` |
| ported | `tpms_bmwg3` | BMW Gen2 and Gen3 TPMS | FSK_PULSE_PCM | `tpms_bmw_g3.c` |
| ported | `tpms_citroen` | Citroen TPMS | FSK_PULSE_PCM | `tpms_citroen.c` |
| ported | `tpms_eezrv` | EezTire E618, Carchet TPMS, TST-507 TPMS | OOK_PULSE_PCM | `tpms_eezrv.c` |
| ported | `tpms_elantra2012` | Elantra2012 TPMS | FSK_PULSE_PCM | `tpms_elantra2012.c` |
| ported | `tpms_ford` | Ford TPMS | FSK_PULSE_PCM | `tpms_ford.c` |
| ported | `tmps_gear_hive` | Gear Hive TPMS sensor | OOK_PULSE_MANCHESTER_ZEROBIT | `tpms_gear_hive.c` |
| ported | `tpms_gm` | GM-Aftermarket TPMS | OOK_PULSE_MANCHESTER_ZEROBIT | `tpms_gm.c` |
| ported | `tpms_honda` | Honda (TRW PPA-GF33) TPMS | FSK_PULSE_PCM | `tpms_honda.c` |
| ported | `tpms_hyundai_vdo` | Hyundai TPMS (VDO) | FSK_PULSE_PCM | `tpms_hyundai_vdo.c` |
| ported | `tpms_imars_t240` | iMars T240 TPMS | OOK_PULSE_PCM | `tpms_imars_t240.c` |
| ported | `tpms_jansite` | Jansite TPMS Model TY02S | FSK_PULSE_PCM | `tpms_jansite.c` |
| ported | `tpms_jansite_solar` | Jansite TPMS Model Solar | FSK_PULSE_PCM | `tpms_jansite_solar.c` |
| ported | `tpms_jansite_ty468` | Jansite TPMS TY-468-eu2 / KKMOON TPMS | OOK_PULSE_PCM | `tpms_jansite_ty468.c` |
| ported | `tpms_jansite_ty588` | Jansite TPMS TY588-EU2 | FSK_PULSE_PCM | `tpms_jansite_ty588.c` |
| ported | `tpms_jeep` | Jeep TPMS | FSK_PULSE_PCM | `tpms_jeep.c` |
| ported | `tpms_kia` | Kia TPMS (-s 1000k) | FSK_PULSE_PCM | `tpms_kia.c` |
| ported | `tpms_mercedes_benz` | Mercedes Benz Sprinter 4500 TPMS sensor | FSK_PULSE_MANCHESTER_ZEROBIT | `tpms_mercedes_benz.c` |
| ported | `tpms_nissan` | Nissan TPMS | FSK_PULSE_PCM | `tpms_nissan.c` |
| ported | `tpms_pmv107j` | PMV-107J (Toyota) TPMS | FSK_PULSE_PCM | `tpms_pmv107j.c` |
| ported | `tpms_porsche` | Porsche Boxster/Cayman TPMS | FSK_PULSE_PCM | `tpms_porsche.c` |
| ported | `tpms_renault` | Renault TPMS | FSK_PULSE_PCM | `tpms_renault.c` |
| ported | `tpms_renault_0435r` | Renault 0435R TPMS | FSK_PULSE_PCM | `tpms_renault_0435r.c` |
| ported | `tpms_schrader_motorcycle` | Schrader Motorcycle TPMS sensor | OOK_PULSE_MANCHESTER_ZEROBIT | `tpms_schrader_motorcycle.c` |
| ported | `tpms_sefis_m3` | Sefis M3 / Careud / Sykik SRTP300 TPMS | FSK_PULSE_PCM | `tpms_sefis_m3.c` |
| ported | `tpms_smartire` | SmarTire TPMS sensor, Aston Martin/Vantage DB9 protocol | OOK_PULSE_PCM | `tpms_smartire.c` |
| ported | `tpms_toyota` | Toyota TPMS | FSK_PULSE_PCM | `tpms_toyota.c` |
| ported | `tpms_truck` | Unbranded SolarTPMS for trucks | FSK_PULSE_PCM | `tpms_truck.c` |
| ported | `tpms_trw_ook` | TRW TPMS OOK OEM and Clone models | OOK_PULSE_MANCHESTER_ZEROBIT | `tpms_trw.c` |
| ported | `tpms_trw_fsk` | TRW TPMS FSK OEM and Clone models | FSK_PULSE_MANCHESTER_ZEROBIT | `tpms_trw.c` |
| ported | `tpms_tyreguard400` | TyreGuard 400 TPMS | OOK_PULSE_MANCHESTER_ZEROBIT | `tpms_tyreguard400.c` |
| ported | `tr_502msv` | TR-502MSV remote smart socket controller | OOK_PULSE_PWM | `tr_502msv.c` |
| ported | `ts_ft002` | TS-FT002 Wireless Ultrasonic Tank Liquid Level Meter With Temperature Sensor | OOK_PULSE_PPM | `ts_ft002.c` |
| ported | `ttx201` | Emos TTX201 Temperature Sensor | OOK_PULSE_MANCHESTER_ZEROBIT | `ttx201.c` |
| ported | `twogig_key2e` | 2GIG-KEY2E-345 encrypted keyfob | OOK_PULSE_PCM | `twogig_key2e.c` |
| ported | `typhur_sync_gold` | Typhur Sync Gold meat thermometer probe | FSK_PULSE_PCM | `typhur_sync_gold.c` |
| ported | `universalfanctrl` | Universal (Reverseable) 24V Fan Controller | OOK_PULSE_PWM | `universalfanctrl.c` |
| ported | `vaillant_vrt340f` | Vaillant calorMatic VRT340f Central Heating Control | OOK_PULSE_DMC | `vaillant_vrt340f.c` |
| ported | `vauno_en8822c` | Vauno EN8822C | OOK_PULSE_PPM | `vauno_en8822c.c` |
| ported | `vevor_7in1` | Vevor Wireless Weather Station 7-in-1 | FSK_PULSE_PCM | `vevor_7in1.c` |
| ported | `visonic_powercode` | Visonic powercode | OOK_PULSE_PWM | `visonic_powercode.c` |
| ported | `vivint` | Vivint Door/Window Sensor, V-DW21R-345/V-DW11-345 | OOK_PULSE_MANCHESTER_ZEROBIT | `vivint.c` |
| ported | `wallarge_cltx001` | WallarGe CLTX001 Outdoor Temperature Sensor | OOK_PULSE_PWM | `wallarge_cltx001.c` |
| ported | `watchman_plus` | Kingspan/Watchman Plus (Niveau) oil tank monitor | OOK_PULSE_PWM | `watchman_plus.c` |
| ported | `watts_thermostat` | Watts WFHT-RF Thermostat | OOK_PULSE_PWM | `watts_thermostat.c` |
| ported | `watts_vision` | Watts Vision thermostat (-f 868.3M) | FSK_PULSE_PCM | `watts_vision.c` |
| ported | `watts_wfht_rf` | Watts WFHT-RF / WFHC-MASTERH&C-RF underfloor heating thermostat | OOK_PULSE_MANCHESTER_ZEROBIT | `watts_wfht_rf.c` |
| ported | `waveman` | Waveman Switch Transmitter | OOK_PULSE_PWM | `waveman.c` |
| ported | `wec2103` | WEC-2103 temperature/humidity sensor | OOK_PULSE_PPM | `wec2103.c` |
| ported | `wg_pb12v1` | WG-PB12V1 Temperature Sensor | OOK_PULSE_PWM | `wg_pb12v1.c` |
| ported | `ws2032` | WS2032 weather station | OOK_PULSE_PWM | `ws2032.c` |
| ported | `wssensor` | Hyundai WS SENZOR Remote Temperature Sensor | OOK_PULSE_PPM | `wssensor.c` |
| ported | `wt1024` | WT0124 Pool Thermometer | OOK_PULSE_PWM | `wt0124.c` |
| ported | `wt450` | WT450, WT260H, WT405H | OOK_PULSE_DMC | `wt450.c` |
| ported | `X10_RF` | X10 RF | OOK_PULSE_PPM | `x10_rf.c` |
| ported | `x10_sec` | X10 Security | OOK_PULSE_PPM | `x10_sec.c` |
| ported | `yale_hsa` | Yale HSA (Home Security Alarm), YES-Alarmkit | OOK_PULSE_PWM | `yale_hsa.c` |
| ported | `bt_rain` | Biltema rain gauge | OOK_PULSE_PPM | `bt_rain.c` |
