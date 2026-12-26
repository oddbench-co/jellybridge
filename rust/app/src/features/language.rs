//! Language tags as media files and Jellyfin write them, compared by meaning.
//!
//! The same language arrives as `en`, `eng` or `en-US`, and German as `de`,
//! `ger` or `deu`. Comparing the text would treat a remembered `en` as a
//! different language from the `eng` of the next episode.

/// ISO 639-1 codes and their ISO 639-2 form (from Debian's iso-codes).
const TWO_LETTER: &str = "\
    aa=aar ab=abk ae=ave af=afr ak=aka am=amh an=arg ar=ara as=asm av=ava ay=aym az=aze ba=bak \
    be=bel bg=bul bi=bis bm=bam bn=ben bo=bod br=bre bs=bos ca=cat ce=che ch=cha co=cos cr=cre \
    cs=ces cu=chu cv=chv cy=cym da=dan de=deu dv=div dz=dzo ee=ewe el=ell en=eng eo=epo es=spa \
    et=est eu=eus fa=fas ff=ful fi=fin fj=fij fo=fao fr=fra fy=fry ga=gle gd=gla gl=glg gn=grn \
    gu=guj gv=glv ha=hau he=heb hi=hin ho=hmo hr=hrv ht=hat hu=hun hy=hye hz=her ia=ina id=ind \
    ie=ile ig=ibo ii=iii ik=ipk io=ido is=isl it=ita iu=iku ja=jpn jv=jav ka=kat kg=kon ki=kik \
    kj=kua kk=kaz kl=kal km=khm kn=kan ko=kor kr=kau ks=kas ku=kur kv=kom kw=cor ky=kir la=lat \
    lb=ltz lg=lug li=lim ln=lin lo=lao lt=lit lu=lub lv=lav mg=mlg mh=mah mi=mri mk=mkd ml=mal \
    mn=mon mr=mar ms=msa mt=mlt my=mya na=nau nb=nob nd=nde ne=nep ng=ndo nl=nld nn=nno no=nor \
    nr=nbl nv=nav ny=nya oc=oci oj=oji om=orm or=ori os=oss pa=pan pi=pli pl=pol ps=pus pt=por \
    qu=que rm=roh rn=run ro=ron ru=rus rw=kin sa=san sc=srd sd=snd se=sme sg=sag si=sin sk=slk \
    sl=slv sm=smo sn=sna so=som sq=sqi sr=srp ss=ssw st=sot su=sun sv=swe sw=swa ta=tam te=tel \
    tg=tgk th=tha ti=tir tk=tuk tl=tgl tn=tsn to=ton tr=tur ts=tso tt=tat tw=twi ty=tah ug=uig \
    uk=ukr ur=urd uz=uzb ve=ven vi=vie vo=vol wa=wln wo=wol xh=xho yi=yid yo=yor za=zha zh=zho \
    zu=zul";

/// Other spellings of a code: ISO 639-2's older ("bibliographic") forms,
/// withdrawn two-letter codes some files still carry, and Bokmål, which files
/// tag as plain Norwegian just as often.
const ALIASES: &str = "\
    alb=sqi arm=hye baq=eus bur=mya chi=zho cze=ces dut=nld fre=fra geo=kat ger=deu gre=ell \
    ice=isl mac=mkd mao=mri may=msa per=fas rum=ron slo=slk tib=bod wel=cym \
    iw=heb in=ind ji=yid mo=ron nob=nor";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageTag {
    /// The three-letter code in its current form, or the text as it came
    /// when it is no known code.
    code: String,
    /// What follows the code (`us`, `br`, `hant`), if anything.
    variant: Option<String>,
}

impl LanguageTag {
    /// `None` when `text` names no language (`und`, or nothing at all).
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_lowercase();
        let (code, variant) = match text.split_once(['-', '_']) {
            Some((code, variant)) => (code, Some(variant)),
            None => (text.as_str(), None),
        };
        if matches!(code, "" | "und" | "mis" | "mul" | "zxx") {
            return None;
        }
        let code = lookup(TWO_LETTER, code).unwrap_or(code);
        let code = lookup(ALIASES, code).unwrap_or(code);
        Some(Self {
            code: code.to_owned(),
            variant: variant
                .filter(|variant| !variant.is_empty())
                .map(str::to_owned),
        })
    }

    pub fn same_language(&self, other: &Self) -> bool {
        self.code == other.code
    }

    /// How well the regional variants agree: 2 when equal, 1 when one side
    /// does not say, 0 when they differ.
    pub fn variant_match(&self, other: &Self) -> u8 {
        match (&self.variant, &other.variant) {
            (mine, theirs) if mine == theirs => 2,
            (Some(_), Some(_)) => 0,
            _ => 1,
        }
    }
}

fn lookup(table: &'static str, code: &str) -> Option<&'static str> {
    table
        .split_ascii_whitespace()
        .filter_map(|pair| pair.split_once('='))
        .find(|(from, _)| *from == code)
        .map(|(_, to)| to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(text: &str) -> LanguageTag {
        LanguageTag::parse(text).unwrap()
    }

    #[test]
    fn one_language_is_recognised_in_all_its_spellings() {
        for spellings in [
            &["en", "eng", "en-US", "EN_gb", " Eng "][..],
            &["de", "ger", "deu", "de-AT"],
            &["zh", "chi", "zho", "zh-Hant"],
            &["no", "nor", "nb", "nob"],
            &["he", "heb", "iw"],
        ] {
            for spelling in spellings {
                assert!(
                    tag(spelling).same_language(&tag(spellings[0])),
                    "{spelling} is {}",
                    spellings[0]
                );
            }
        }
    }

    #[test]
    fn languages_with_similar_codes_stay_apart() {
        for (one, other) in [("es", "est"), ("sv", "swa"), ("nn", "no"), ("pt", "pl")] {
            assert!(!tag(one).same_language(&tag(other)), "{one} is not {other}");
        }
    }

    #[test]
    fn no_language_is_not_a_language() {
        for text in ["", "  ", "und", "UND", "mis", "mul", "zxx", "-US"] {
            assert_eq!(LanguageTag::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn an_unknown_code_still_equals_itself() {
        assert!(tag("qaa").same_language(&tag("QAA")));
        assert!(!tag("qaa").same_language(&tag("qab")));
    }

    #[test]
    fn variants_rank_equal_over_unknown_over_different() {
        assert_eq!(tag("pt-BR").variant_match(&tag("por-br")), 2);
        assert_eq!(tag("pt").variant_match(&tag("por")), 2);
        assert_eq!(tag("pt-BR").variant_match(&tag("por")), 1);
        assert_eq!(tag("pt-BR").variant_match(&tag("pt-PT")), 0);
    }

    #[test]
    fn the_tables_are_whole() {
        assert_eq!(TWO_LETTER.split_ascii_whitespace().count(), 183);
        assert_eq!(ALIASES.split_ascii_whitespace().count(), 25);
        for pair in TWO_LETTER
            .split_ascii_whitespace()
            .chain(ALIASES.split_ascii_whitespace())
        {
            let (from, to) = pair.split_once('=').unwrap();
            assert!((2..=3).contains(&from.len()) && to.len() == 3, "{pair}");
        }
    }
}
