# French residential rent receipts

## Reference hierarchy

The canonical document template is the [Service-Public rent receipt model](https://www.service-public.gouv.fr/particuliers/vosdroits/R54103), which links to the [ANIL furnished/unfurnished residential model](https://www.anil.org/fileadmin/ANIL/modeles_courriers/Location/modele_quittance_de_loyer_location_vide_ou_meublee.doc). Reviewed on 2026-12-31. The controlling statutory rule is [Article 21 of Law No. 89-462 of 6 July 1989](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000028806698/). [Service-Public's explanatory page](https://www.service-public.gouv.fr/particuliers/vosdroits/F35247) clarifies the difference between a rent receipt for full settlement and a receipt for a partial payment.

Secondary sources for cross-checking only: [LegalPlace](https://www.legalplace.fr/guides/mentions-obligatoires-quittance-loyer/) and [Selectra](https://selectra.info/demenagement/location/quittance-loyer). Where sources differ, the current law and official model prevail.

## Application rules

- A full rent receipt is free and can be generated only when the recorded rent plus charges has been fully settled. An outstanding balance or unreconciled surplus must not produce it.
- Identify the actual landlord (individual or SCI) and postal address, all tenants named in the lease and their postal address, the rented property, and the precise rental period. The tenant postal address defaults to the rented address unless an alternative is recorded.
- Distinguish rent excluding charges from the charge amount, with the charge method where known. The applicable charge mode is snapshotted on each new due alongside its amounts and remains unchanged when lease terms are edited. Existing dues without a reliable mode snapshot retain an unknown value and use the truthful generic label “Charges”; do not infer their history from the current lease. Show the total numerically and in French words. Do not invent a separate charge or an energy-saving contribution absent from the model.
- Record the date the payment was received (the last payment for split payments), the issue date and the declared place of issue. Never fabricate missing data.
- Include space for the owner or authorized representative's signature. The PDF generator does not sign, deliver or claim that a receipt has been sent. The owner signs before transmission. An explicit tenant agreement is required for electronic delivery.
- Preserve issued PDF bytes and the printed tenant name without rewriting them after later changes to profile or tenancy. Older PDFs keep their original bytes; legacy document labels may still use the current lease name when a recipient snapshot was not recorded. Existing property-specific landlord addresses are intentionally blank until the user supplies them.
- Following Article 21, a partial payment requires a **separate payment receipt** rather than a full rent receipt. Generate a distinct payment receipt from the individual credited payment. The document shows the receipt amount, the cumulative amount allocated to the period and the known balance immediately after that payment, with no invented breakdown of the partial payment between rent and charges. The action appears in the global dashboard until the receipt or the final full rent receipt is generated. Once the final rent receipt is issued, existing partial PDFs remain immutable and are labelled superseded; no new partial receipt is necessary for that period. Sign before transmitting. The application does not send documents or track delivery.

The demo includes only invented details and labels newly generated demo PDFs as fictitious. This layout follows the official reference, not a governmental certification.
