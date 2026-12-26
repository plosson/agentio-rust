//! Render a Peppol Invoice or CreditNote when the supplier omitted a PDF.
mod pdf;
use crate::cli::{Result, invalid};
use pdf::*;
use roxmltree::Node;

#[derive(Clone, Copy)]
struct Field<'a>(Option<Node<'a, 'a>>);
impl<'a> Field<'a> {
    fn children(self, name: &'static str) -> impl Iterator<Item = Self> {
        self.0
            .into_iter()
            .flat_map(|node| node.children())
            .filter(move |n| n.tag_name().name() == name)
            .map(|n| Self(Some(n)))
    }
    fn at(self, path: &str) -> Self {
        Self(self.0.and_then(|start| {
            path.split('/').try_fold(start, |node, name| {
                node.children().find(|n| n.tag_name().name() == name)
            })
        }))
    }
    fn value(self, path: &str) -> &'a str {
        self.at(path)
            .0
            .and_then(|n| n.text())
            .unwrap_or("")
            .trim_matches(crate::cli::js_space)
    }
    fn attr(self, key: &str) -> &'a str {
        self.0.and_then(|n| n.attribute(key)).unwrap_or("")
    }
}
fn first<'a>(choices: &[&'a str]) -> &'a str {
    choices
        .iter()
        .copied()
        .find(|s| !s.is_empty())
        .unwrap_or("")
}
fn date(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..10]
            .iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        format!("{}/{}/{}", &s[8..10], &s[5..7], &s[..4])
    } else {
        first(&[s, "—"]).into()
    }
}
fn number(s: &str) -> String {
    crate::cli::numeric_option(s)
        .map(crate::cli::decimal_string)
        .unwrap_or_else(|| "NaN".into())
}
fn money(s: &str, currency: &str) -> String {
    if s.is_empty() {
        return "—".into();
    }
    match crate::cli::numeric_option(s) {
        Some(n) if n.is_finite() => format!("{} {currency}", crate::cli::fixed_two(n)),
        _ => format!("{s} {currency}"),
    }
}
fn name(p: Field<'_>) -> &str {
    first(&[
        p.value("PartyName/Name"),
        p.value("PartyLegalEntity/RegistrationName"),
    ])
}
fn party(d: &mut Layout, p: Field, x: f32) {
    let mut vat = "";
    for scheme in p.children("PartyTaxScheme") {
        let id = scheme.value("CompanyID");
        if !id.is_empty() && scheme.value("TaxScheme/ID").eq_ignore_ascii_case("VAT") {
            vat = id;
            break;
        }
        vat = first(&[vat, id]);
    }
    let reg = p.value("PartyLegalEntity/CompanyID");
    let a = p.at("PostalAddress");
    let city = format!("{} {}", a.value("PostalZone"), a.value("CityName"));
    for (i, (prefix, s)) in [
        ("", name(p)),
        ("", a.value("StreetName")),
        ("", a.value("AdditionalStreetName")),
        ("", city.trim_matches(crate::cli::js_space)),
        ("", a.value("Country/IdentificationCode")),
        ("VAT: ", vat),
        ("Reg. #: ", if reg == vat { "" } else { reg }),
        ("", p.value("Contact/ElectronicMail")),
        ("", p.value("Contact/Telephone")),
    ]
    .into_iter()
    .enumerate()
    {
        if s.is_empty() {
            continue;
        }
        let size = if i == 0 { 10. } else { 9. };
        let full = format!("{prefix}{s}");
        let line = pdf::truncate(&full, size, i == 0, 247.64);
        d.put(x, &line, size, i == 0, if i >= 5 { MUTED } else { INK });
        d.y -= size + 2.;
    }
}
fn table(d: &mut Layout, root: Field, credit: bool, currency: &str) {
    const COL: [f32; 6] = [46., 68., -374., -444., -482., -558.];
    d.space(24.);
    d.band();
    d.y -= 10.;
    for (x, label) in
        COL.into_iter()
            .zip(["#", "Description", "Qty", "Unit price", "VAT", "Line total"])
    {
        d.put(x, label, 9., true, ACCENT);
    }
    d.y -= 6.;
    d.rule();
    d.y -= 4.;
    for (i, row) in root
        .children(if credit {
            "CreditNoteLine"
        } else {
            "InvoiceLine"
        })
        .enumerate()
    {
        let desc = first(&[
            row.value("Item/Name"),
            row.value("Item/Description"),
            row.value("Note"),
        ]);
        let lines = wrap(desc, 258.);
        let qty = if credit {
            "CreditedQuantity"
        } else {
            "InvoicedQuantity"
        };
        let q = format!(
            "{} {}",
            number(first(&[row.value(qty), "1"])),
            row.at(qty).attr("unitCode")
        );
        let tax = row.value("Item/ClassifiedTaxCategory/Percent");
        let percent = if tax.is_empty() {
            "—".to_string()
        } else {
            format!("{}%", number(tax))
        };
        // A fresh A4 page has 745.89 points between margins. Leave 8 for row padding.
        const PAGE_LINES: usize = 67;
        let height = (lines.len().min(PAGE_LINES) * 11 + 4).max(12) as f32;
        d.space(height + 4.);
        let top = d.y;
        d.y -= 10.;
        d.put(COL[0], &(i + 1).to_string(), 9., false, INK);
        for (index, line) in lines.iter().take(PAGE_LINES).enumerate() {
            d.y = top - 10. - index as f32 * 11.;
            d.put(COL[1], line, 9., false, INK);
        }
        d.y = top - 10.;
        d.put(COL[2], q.trim_matches(crate::cli::js_space), 9., false, INK);
        d.put(
            COL[3],
            &money(first(&[row.value("Price/PriceAmount"), "0"]), currency),
            9.,
            false,
            INK,
        );
        d.put(COL[4], &percent, 9., false, INK);
        d.put(
            COL[5],
            &money(first(&[row.value("LineExtensionAmount"), "0"]), currency),
            9.,
            false,
            INK,
        );
        d.y = top - height + 5.;
        for line in lines.iter().skip(PAGE_LINES) {
            d.space(16.);
            d.y -= 11.;
            d.put(COL[1], line, 9., false, INK);
        }
        d.y -= 3.;
        d.rule();
        d.y -= 2.;
    }
}
fn totals(d: &mut Layout, root: Field, currency: &str) {
    let t = root.at("LegalMonetaryTotal");
    d.space(120.);
    d.y -= 10.;
    let mut row = |label: &str, val: String, bold: bool| {
        d.space(14.);
        let color = if bold { ACCENT } else { INK };
        let size = if bold { 11. } else { 10. };
        d.put(315.28, label, size, bold, color);
        d.put(-555.28, &val, size, bold, color);
        d.y -= 14.;
    };
    row(
        "Subtotal (excl. tax)",
        money(
            first(&[
                t.value("TaxExclusiveAmount"),
                t.value("LineExtensionAmount"),
            ]),
            currency,
        ),
        false,
    );
    for sub in root
        .children("TaxTotal")
        .flat_map(|n| n.children("TaxSubtotal"))
    {
        let rate = sub.value("TaxCategory/Percent");
        let cat = sub.value("TaxCategory/ID");
        let mut label = "VAT".to_string();
        if !rate.is_empty() {
            label += &format!(" {}%", number(rate))
        }
        if !cat.is_empty() {
            label += &format!(" [{cat}]")
        }
        row(
            &label,
            money(first(&[sub.value("TaxAmount"), "0"]), currency),
            false,
        );
    }
    let prepaid = t.value("PrepaidAmount");
    if !matches!(prepaid, "" | "0" | "0.00") {
        row("Prepaid", format!("-{}", money(prepaid, currency)), false)
    }
    let due = t.value("PayableAmount");
    row(
        "Total (incl. tax)",
        money(first(&[t.value("TaxInclusiveAmount"), due]), currency),
        false,
    );
    row("Amount due", money(due, currency), true);
    d.y -= 4.;
}
fn payment(d: &mut Layout, p: Field) {
    let iban = p.value("PayeeFinancialAccount/ID");
    let reference = p.value("PaymentID");
    if iban.is_empty() && reference.is_empty() {
        return;
    }
    let bic = p.value("PayeeFinancialAccount/FinancialInstitutionBranch/ID");
    let holder = p.value("PayeeFinancialAccount/Name");
    let code = first(&[
        p.value("PaymentMeansCode"),
        p.at("PaymentMeansCode").attr("listID"),
    ]);
    let structured = reference.len() == 18
        && reference.bytes().enumerate().all(|(i, b)| match i {
            0 | 1 | 16 | 17 => b == b'+',
            5 | 10 => b == b'/',
            _ => b.is_ascii_digit(),
        });
    let kind = first(&[
        p.at("InstructionID").attr("schemeID"),
        if structured { "structured" } else { "free" },
    ]);
    d.space(60.);
    d.y -= 6.;
    d.rule();
    d.y -= 12.;
    d.put(40., "Payment", 10., true, ACCENT);
    d.y -= 12.;
    if !iban.is_empty() {
        let mut line = format!("IBAN: {iban}");
        if !bic.is_empty() {
            line += &format!("   BIC: {bic}")
        }
        d.put(40., &line, 9., false, INK);
        d.y -= 12.;
    }
    for (label, val, color) in [
        ("Beneficiary", holder, INK),
        (&format!("Reference ({kind})"), reference, INK),
        ("Means (UNCL 4461 code)", code, MUTED),
    ] {
        if !val.is_empty() {
            d.put(40., &format!("{label}: {val}"), 9., false, color);
            d.y -= 12.;
        }
    }
}
pub(super) fn render(node: Node) -> Result<Vec<u8>> {
    let kind = node.tag_name().name();
    let credit = match kind {
        "CreditNote" => true,
        "Invoice" => false,
        _ => return Err(invalid("Not a UBL Invoice or CreditNote document")),
    };
    let root = Field(Some(node));
    let line = root.at(if credit {
        "CreditNoteLine"
    } else {
        "InvoiceLine"
    });
    let currency = first(&[
        root.value("DocumentCurrencyCode"),
        line.at("LineExtensionAmount").attr("currencyID"),
        line.at("Price/PriceAmount").attr("currencyID"),
        "EUR",
    ]);
    let id = root.value("ID");
    let seller = root.at("AccountingSupplierParty/Party");
    let buyer = root.at("AccountingCustomerParty/Party");
    let mut d = Layout::new();
    d.put(
        40.,
        if credit { "CREDIT NOTE" } else { "INVOICE" },
        22.,
        true,
        ACCENT,
    );
    d.y += 2.;
    let issue = date(root.value("IssueDate"));
    let due = date(root.value("DueDate"));
    for (label, val) in [
        ("Number:", id),
        ("Issue date:", &issue),
        ("Due date:", &due),
        ("Currency:", currency),
        (
            "Buyer ref.:",
            first(&[root.value("BuyerReference"), root.value("OrderReference")]),
        ),
    ] {
        if label == "Buyer ref.:" && val.is_empty() {
            continue;
        }
        d.put(355.28, label, 9., false, MUTED);
        d.put(427.28, val, 9., true, INK);
        d.y -= 12.;
    }
    d.y -= 10.;
    d.put(40., "From", 8., true, MUTED);
    d.put(307.64, "Bill to", 8., true, MUTED);
    d.y -= 12.;
    let top = d.y;
    party(&mut d, seller, 40.);
    let end = d.y;
    d.y = top;
    party(&mut d, buyer, 307.64);
    d.y = d.y.min(end) - 12.;
    let note = root.value("Note");
    if !note.is_empty() {
        for l in wrap(note, 515.28).iter().take(4) {
            d.put(40., l, 9., false, MUTED);
            d.y -= 11.;
        }
        d.y -= 4.;
    }
    table(&mut d, root, credit, currency);
    totals(&mut d, root, currency);
    payment(&mut d, root.at("PaymentMeans"));
    d.y = 30.;
    d.put(40.,"Rendered by agentio from the UBL Peppol document. This is a machine-generated visual rendition — the UBL XML is the legal document.",7.5,false,MUTED);
    Ok(d.finish(&format!("{kind} {id}"), name(seller)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_non_billing_xml() {
        let doc = roxmltree::Document::parse("<Order/>").unwrap();
        assert!(render(doc.root_element()).is_err());
    }
    #[test]
    fn long_words_wrap_without_loss() {
        let text = "€".repeat(300);
        let lines = wrap(&text, 258.);
        assert!(lines.len() > 1);
        assert_eq!(lines.join(""), text);
    }
    #[test]
    #[ignore = "requires the pinned Bun reference in the Docker dev image"]
    fn compare_bun() {
        let measurements = std::process::Command::new("bun")
            .arg("tests/ubl-metrics.ts")
            .output()
            .unwrap();
        assert!(measurements.status.success());
        assert!(
            measurements.stdout == include_bytes!("pdf/metrics.rs"),
            "Regenerate Helvetica metrics with tests/ubl-metrics.ts"
        );
        let dir = tempfile::tempdir().unwrap();
        for (kind, count, qty) in [
            ("Invoice", 95, "InvoicedQuantity"),
            ("CreditNote", 1, "CreditedQuantity"),
        ] {
            let line = format!(
                r#"<cac:{kind}Line><{qty} unitCode="HUR">2.00</{qty}><LineExtensionAmount currencyID="EUR">12</LineExtensionAmount><Item><Name>Développement (A) &amp; B</Name><ClassifiedTaxCategory><Percent>21.0</Percent></ClassifiedTaxCategory></Item><Price><PriceAmount>6.00</PriceAmount></Price></cac:{kind}Line>"#
            );
            let xml = format!(
                r#"<{kind} xmlns:cac="urn:fixture">
            <ID>00042</ID><IssueDate>2026-03-04</IssueDate><BuyerReference>Order-42</BuyerReference>
            <AccountingSupplierParty><Party><PartyLegalEntity><RegistrationName>Soci&#233;t&#233;</RegistrationName><CompanyID>001</CompanyID></PartyLegalEntity>
            <PartyTaxScheme><CompanyID>BE001</CompanyID><TaxScheme><ID>VAT</ID></TaxScheme></PartyTaxScheme>
            <PostalAddress><StreetName>Rue A</StreetName><CityName>Liège</CityName><PostalZone>4000</PostalZone></PostalAddress>
            <Contact><ElectronicMail>demo@example.org</ElectronicMail></Contact></Party></AccountingSupplierParty>
            <AccountingCustomerParty><Party><PartyName><Name>Buyer</Name></PartyName></Party></AccountingCustomerParty>
            <Note>Test 123</Note>{}
            <TaxTotal><TaxSubtotal><TaxAmount>2.52</TaxAmount><TaxCategory><ID>S</ID><Percent>21</Percent></TaxCategory></TaxSubtotal></TaxTotal>
            <LegalMonetaryTotal><TaxExclusiveAmount>12</TaxExclusiveAmount><TaxInclusiveAmount>14.52</TaxInclusiveAmount><PrepaidAmount>4</PrepaidAmount><PayableAmount>10.52</PayableAmount></LegalMonetaryTotal>
            <PaymentMeans><PaymentMeansCode>30</PaymentMeansCode><PaymentID>++123/1234/12345++</PaymentID><PayeeFinancialAccount><ID>BE00</ID><Name>Supplier</Name><FinancialInstitutionBranch><ID>ABC</ID></FinancialInstitutionBranch></PayeeFinancialAccount></PaymentMeans>
            </{kind}>"#,
                line.repeat(count)
            );
            compare_pdf(&dir, &xml);
        }
        let description = "AVANT WAVE Design &amp; développement – atelier ".repeat(4);
        let line = format!(
            r#"<InvoiceLine><InvoicedQuantity unitCode="DAY">1.25</InvoicedQuantity><LineExtensionAmount currencyID="USD">0.125</LineExtensionAmount><Item><Name>{description}</Name></Item><Price><PriceAmount>1.125</PriceAmount></Price></InvoiceLine>"#
        );
        let xml = format!(
            r#"<Invoice><ID>123–A</ID><AccountingSupplierParty><Party><PartyName><Name>AVATAR Wide Works &amp; Associates — International Design Studio</Name></PartyName></Party></AccountingSupplierParty>
        <Note>{description}</Note>{}<LegalMonetaryTotal><PayableAmount>-10.125</PayableAmount></LegalMonetaryTotal></Invoice>"#,
            line.repeat(27)
        );
        compare_pdf(&dir, &xml);
        compare_pdf(
            &dir,
            "<CreditNote><ID>B-42</ID><CreditNoteLine><Item/></CreditNoteLine><LegalMonetaryTotal><PayableAmount>0</PayableAmount></LegalMonetaryTotal></CreditNote>",
        );
    }
    fn compare_pdf(dir: &tempfile::TempDir, xml: &str) {
        use std::process::Command;
        let doc = roxmltree::Document::parse(xml).unwrap();
        std::fs::write(dir.path().join("input.xml"), xml.as_bytes()).unwrap();
        std::fs::write(
            dir.path().join("output.pdf"),
            render(doc.root_element()).unwrap(),
        )
        .unwrap();
        assert!(
            Command::new("bun")
                .arg("tests/ubl.ts")
                .arg(dir.path())
                .status()
                .unwrap()
                .success()
        );
    }
}
