//! Assinatura visível e estrutura do PDF.
//!
//! O arquivo recebe duas atualizações incrementais, o que preserva os bytes originais:
//! a primeira cria o widget e a segunda preenche a assinatura.

mod escrita;
#[cfg(test)]
mod testes;

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Local, Offset, TimeZone};
use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat, xref::XrefRecovery};
use sha2::{Digest, Sha256};

use crate::erros::{ERRO_DRIVER, ErroAssinatura, PDF_INVALIDO};
use escrita::{Escritor, em_bytes};

const FLAG_IMPRIMIR: i64 = 4;
const FLAG_IMPRIMIR_BLOQUEADO: i64 = 132;
const PROFUNDIDADE_MAXIMA: usize = 64;

type R<T> = Result<T, String>;

fn invalido(_: String) -> ErroAssinatura {
    ErroAssinatura::new(PDF_INVALIDO)
}

// ---------------------------------------------------------------- leitura

fn abrir(pdf: &[u8]) -> R<Document> {
    let documento = Document::load_mem(pdf).map_err(|e| e.to_string())?;
    if documento.was_encrypted() || documento.trailer.has(b"Encrypt") {
        return Err("documento criptografado".into());
    }
    if documento.xref_recovery == Some(XrefRecovery::Reconstructed) {
        return Err("referência cruzada danificada".into());
    }
    Ok(documento)
}

fn resolver<'a>(documento: &'a Document, objeto: &'a Object) -> R<&'a Object> {
    documento
        .dereference(objeto)
        .map(|(_, o)| o)
        .map_err(|e| e.to_string())
}

fn dicionario<'a>(documento: &'a Document, objeto: &'a Object) -> R<&'a Dictionary> {
    resolver(documento, objeto)?
        .as_dict()
        .map_err(|_| "dicionário esperado".to_string())
}

fn lista<'a>(documento: &'a Document, objeto: &'a Object) -> R<&'a Vec<Object>> {
    resolver(documento, objeto)?
        .as_array()
        .map_err(|_| "lista esperada".to_string())
}

fn id_raiz(documento: &Document) -> R<ObjectId> {
    documento
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .map_err(|_| "trailer sem /Root".to_string())
}

fn raiz(documento: &Document) -> R<&Dictionary> {
    documento
        .get_dictionary(id_raiz(documento)?)
        .map_err(|e| e.to_string())
}

/// Texto de uma string do PDF: UTF-16BE com BOM, UTF-8 com BOM ou PDFDocEncoding.
fn texto_pdf(bytes: &[u8]) -> String {
    if let Some(resto) = bytes.strip_prefix(&[0xfe, 0xff]) {
        let unidades: Vec<u16> = resto
            .as_chunks::<2>()
            .0
            .iter()
            .map(|par| u16::from_be_bytes(*par))
            .collect();
        return String::from_utf16_lossy(&unidades);
    }
    if let Some(resto) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(resto).into_owned();
    }
    bytes.iter().map(|&b| b as char).collect()
}

/// String de texto do PDF: PDFDocEncoding quando possível, senão UTF-16BE com BOM.
fn string_texto(texto: &str) -> Object {
    let simples = |c: char| matches!(c as u32, 0x20..=0x7e | 0xa1..=0xff) && c as u32 != 0xad;
    if texto.chars().all(simples) {
        return Object::String(
            texto.chars().map(|c| c as u8).collect(),
            StringFormat::Literal,
        );
    }
    let mut bytes = vec![0xfe, 0xff];
    for unidade in texto.encode_utf16() {
        bytes.extend_from_slice(&unidade.to_be_bytes());
    }
    Object::String(bytes, StringFormat::Hexadecimal)
}

/// Páginas na ordem do documento, pelas referências da árvore de páginas.
fn paginas(documento: &Document, raiz: &Dictionary) -> R<Vec<ObjectId>> {
    let inicio = raiz
        .get(b"Pages")
        .and_then(Object::as_reference)
        .map_err(|_| "/Pages ausente".to_string())?;
    let mut resultado = Vec::new();
    let mut visitados = HashSet::new();
    let mut pilha = vec![inicio];
    while let Some(id) = pilha.pop() {
        if !visitados.insert(id) {
            continue;
        }
        let no = documento.get_dictionary(id).map_err(|e| e.to_string())?;
        match no.get(b"Kids") {
            Ok(filhos) => {
                let filhos = lista(documento, filhos)?;
                for filho in filhos.iter().rev() {
                    pilha.push(
                        filho
                            .as_reference()
                            .map_err(|_| "/Kids inválido".to_string())?,
                    );
                }
            }
            Err(_) => resultado.push(id),
        }
    }
    Ok(resultado)
}

/// Nomes dos campos já assinados, na ordem do PDF e sem repetição.
///
/// Alguns geradores repetem a mesma referência em /Fields uma vez por página, por isso a repetição
/// é descartada; cada assinatura precisa contar uma única vez no cálculo da posição.
fn campos_assinados(documento: &Document, raiz: &Dictionary) -> R<Vec<String>> {
    let Ok(form) = raiz.get(b"AcroForm") else {
        return Ok(Vec::new());
    };
    let form = dicionario(documento, form)?;
    let campos = match form.get(b"Fields") {
        Ok(campos) => lista(documento, campos)?.clone(),
        Err(_) => Vec::new(),
    };
    let mut nomes = Vec::new();
    let mut visitados = HashSet::new();
    visitar_campos(documento, &campos, "", None, &mut visitados, &mut nomes, 0)?;
    Ok(nomes)
}

fn visitar_campos(
    documento: &Document,
    campos: &[Object],
    prefixo: &str,
    tipo_herdado: Option<&[u8]>,
    visitados: &mut HashSet<usize>,
    nomes: &mut Vec<String>,
    profundidade: usize,
) -> R<()> {
    if profundidade > PROFUNDIDADE_MAXIMA {
        return Err("campos aninhados demais".into());
    }
    for bruto in campos {
        let chave = match bruto {
            Object::Reference((numero, geracao)) => ((*numero as usize) << 16) | *geracao as usize,
            direto => usize::MAX - (direto as *const Object as usize),
        };
        if !visitados.insert(chave) {
            continue;
        }
        let Ok(campo) = resolver(documento, bruto)?.as_dict() else {
            continue;
        };
        let parcial = match campo.get(b"T") {
            Ok(Object::String(bytes, _)) => texto_pdf(bytes),
            _ => String::new(),
        };
        let nome = [prefixo, &parcial]
            .iter()
            .filter(|p| !p.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join(".");
        let tipo = match campo.get(b"FT") {
            Ok(Object::Name(tipo)) => Some(tipo.as_slice()),
            _ => tipo_herdado,
        };
        if tipo == Some(b"Sig") && campo.has(b"V") && !nomes.contains(&nome) {
            nomes.push(nome.clone());
        }
        if let Ok(filhos) = campo.get(b"Kids") {
            let filhos = lista(documento, filhos)?.clone();
            visitar_campos(
                documento,
                &filhos,
                &nome,
                tipo,
                visitados,
                nomes,
                profundidade + 1,
            )?;
        }
    }
    Ok(())
}

/// Uma certificação DocMDP com /P 1 proíbe qualquer alteração no documento.
fn exigir_edicao_permitida(documento: &Document, raiz: &Dictionary) -> R<()> {
    let Ok(permissoes) = raiz.get(b"Perms") else {
        return Ok(());
    };
    let permissoes = dicionario(documento, permissoes)?;
    let Ok(docmdp) = permissoes.get(b"DocMDP") else {
        return Ok(());
    };
    let assinatura = dicionario(documento, docmdp)?;
    let Ok(referencias) = assinatura.get(b"Reference") else {
        return Ok(());
    };
    for referencia in lista(documento, referencias)? {
        let referencia = dicionario(documento, referencia)?;
        let Ok(parametros) = referencia.get(b"TransformParams") else {
            continue;
        };
        let parametros = dicionario(documento, parametros)?;
        let p = match parametros.get(b"P") {
            Ok(valor) => resolver(documento, valor)?
                .as_i64()
                .map_err(|e| e.to_string())?,
            Err(_) => 2,
        };
        if p == 1 {
            return Err("documento certificado sem permissão de alteração".into());
        }
    }
    Ok(())
}

/// Falha antes do pedido de senha, para não gastar uma tentativa à toa.
pub fn validar(pdf: &[u8]) -> Result<(), ErroAssinatura> {
    (|| {
        let documento = abrir(pdf)?;
        let raiz = raiz(&documento)?;
        if paginas(&documento, raiz)?.is_empty() {
            return Err("documento sem páginas".to_string());
        }
        exigir_edicao_permitida(&documento, raiz)?;
        campos_assinados(&documento, raiz)?;
        Ok(())
    })()
    .map_err(invalido)
}

// ---------------------------------------------------------------- geometria

#[derive(Debug, Clone, PartialEq)]
pub struct Posicao {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub nome_campo: String,
}

pub fn calcular_posicao(nome: &str, anteriores: &[String]) -> Posicao {
    let mut n = 0usize;
    let mut deslocamento = 0.0;
    for campo in anteriores {
        n += 1;
        deslocamento += campo.chars().count() as f64 * 3.6;
        if n.is_multiple_of(3) {
            deslocamento = 0.0;
        }
    }
    let x1 = 10.0 + 25.0 * (n / 3) as f64;
    let y1 = 65.0 + deslocamento;
    Posicao {
        x1,
        y1,
        x2: x1 + 35.0,
        y2: y1 + nome.chars().count() as f64 * 3.6,
        nome_campo: format!("{nome} - {n}"),
    }
}

fn numero(valor: f64) -> Object {
    let arredondado = (valor * 10000.0).round() / 10000.0;
    if arredondado.fract() == 0.0 {
        Object::Integer(arredondado as i64)
    } else {
        Object::Real(arredondado as f32)
    }
}

// ---------------------------------------------------------------- aparência

/// `FULANO:12345678901` vira `FULANO:******78901`.
pub fn mascarar(nome: &str) -> String {
    let (pessoa, cpf) = nome.rsplit_once(':').unwrap_or(("", nome));
    let final_cpf: String = cpf.chars().skip(6).collect();
    format!("{pessoa}:******{final_cpf}")
}

/// Texto em WinAnsiEncoding, para a fonte padrão Helvetica.
fn texto_winansi(texto: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for c in texto.chars() {
        let b = match c as u32 {
            v @ (0x20..=0x7e | 0xa0..=0xff) => v as u8,
            _ => b'?',
        };
        bytes.push(b);
    }
    let mut saida = Vec::new();
    escrita::string_literal(&bytes, &mut saida);
    saida
}

/// Selo com o texto subindo pela margem esquerda da caixa, como o carimbo girado em 90° do
/// assinador original: fonte de 6 pt e linhas de base a 7,5 pt e 15 pt da borda esquerda.
fn aparencia(posicao: &Posicao, nome: &str) -> Object {
    let largura = posicao.x2 - posicao.x1;
    let altura = posicao.y2 - posicao.y1;
    let mut conteudo = b"q BT /F1 6 Tf 0 1 -1 0 7.5 0 Tm ".to_vec();
    conteudo.extend(texto_winansi("Assinado eletronicamente por:"));
    conteudo.extend_from_slice(b" Tj 0 1 -1 0 15 0 Tm ");
    conteudo.extend(texto_winansi(&mascarar(nome)));
    conteudo.extend_from_slice(b" Tj ET Q");

    let fonte = Dictionary::from_iter([
        ("Type", Object::Name(b"Font".to_vec())),
        ("Subtype", Object::Name(b"Type1".to_vec())),
        ("BaseFont", Object::Name(b"Helvetica".to_vec())),
        ("Encoding", Object::Name(b"WinAnsiEncoding".to_vec())),
    ]);
    let recursos = Dictionary::from_iter([(
        "Font",
        Object::Dictionary(Dictionary::from_iter([("F1", Object::Dictionary(fonte))])),
    )]);
    let dicionario = Dictionary::from_iter([
        ("Type", Object::Name(b"XObject".to_vec())),
        ("Subtype", Object::Name(b"Form".to_vec())),
        (
            "BBox",
            Object::Array(vec![
                numero(0.0),
                numero(0.0),
                numero(largura),
                numero(altura),
            ]),
        ),
        ("Resources", Object::Dictionary(recursos)),
    ]);
    Object::Stream(lopdf::Stream::new(dicionario, conteudo))
}

// ---------------------------------------------------------------- revisões

/// Objetos alterados ou criados, consultados antes do documento original.
struct Alteracoes<'a> {
    documento: &'a Document,
    objetos: BTreeMap<ObjectId, Object>,
}

impl<'a> Alteracoes<'a> {
    fn atual(&self, id: ObjectId) -> R<Object> {
        match self.objetos.get(&id) {
            Some(objeto) => Ok(objeto.clone()),
            None => self
                .documento
                .get_object(id)
                .cloned()
                .map_err(|e| e.to_string()),
        }
    }

    fn atual_dicionario(&self, id: ObjectId) -> R<Dictionary> {
        match self.atual(id)? {
            Object::Dictionary(d) => Ok(d),
            _ => Err("dicionário esperado".into()),
        }
    }

    /// Acrescenta `referencia` à lista `dono[chave]`, direta ou indireta, ou cria a lista.
    /// Devolve `true` se o próprio `dono` mudou.
    fn anexar(&mut self, dono: &mut Dictionary, chave: &[u8], referencia: ObjectId) -> R<bool> {
        let valor = Object::Reference(referencia);
        match dono.get_mut(chave) {
            Err(_) => {
                dono.set(chave, Object::Array(vec![valor]));
                Ok(true)
            }
            Ok(Object::Array(itens)) => {
                itens.push(valor);
                Ok(true)
            }
            Ok(Object::Reference(id)) => {
                let id = *id;
                // Uma mesma lista pode ser compartilhada entre páginas e /Fields.
                let Object::Array(mut itens) = self.atual(id)? else {
                    return Err("lista esperada".into());
                };
                if !itens.contains(&valor) {
                    itens.push(valor);
                    self.objetos.insert(id, Object::Array(itens));
                }
                Ok(false)
            }
            Ok(_) => Err("lista esperada".into()),
        }
    }

    fn gravar(&mut self, escritor: &mut Escritor) -> BTreeMap<ObjectId, usize> {
        let corpos = self
            .objetos
            .iter()
            .map(|(id, objeto)| (*id, em_bytes(objeto)))
            .collect();
        self.objetos.clear();
        escritor.gravar_revisao(&corpos)
    }
}

enum LocalForm {
    Indireto(ObjectId),
    NaRaiz,
}

fn data_pdf<Tz: TimeZone>(agora: &DateTime<Tz>) -> String {
    let segundos = agora.offset().fix().local_minus_utc();
    let sinal = if segundos < 0 { '-' } else { '+' };
    let minutos = segundos.abs() / 60;
    format!(
        "D:{}{sinal}{:02}'{:02}'",
        agora.naive_local().format("%Y%m%d%H%M%S"),
        minutos / 60,
        minutos % 60
    )
}

/// PDF com /Contents reservado, à espera do CMS.
#[derive(Debug)]
pub struct DocumentoPreparado {
    pub digest: [u8; 32],
    pub posicao: Posicao,
    dados: Vec<u8>,
    /// Posição do primeiro dígito hexadecimal de /Contents.
    inicio_hex: usize,
    capacidade_hex: usize,
}

impl DocumentoPreparado {
    pub fn embutir(mut self, der: &[u8]) -> Result<Vec<u8>, ErroAssinatura> {
        let hex: Vec<u8> = der
            .iter()
            .flat_map(|b| format!("{b:02x}").into_bytes())
            .collect();
        if hex.len() > self.capacidade_hex {
            return Err(ErroAssinatura::new(ERRO_DRIVER));
        }
        self.dados[self.inicio_hex..self.inicio_hex + hex.len()].copy_from_slice(&hex);
        Ok(self.dados)
    }
}

const MODELO_BYTE_RANGE: &[u8] = b"[0 0000000000 0000000000 0000000000]";

/// Grava as duas revisões, deixando /Contents vazio, e calcula o hash do /ByteRange.
pub fn preparar(
    pdf: &[u8],
    nome: &str,
    reserva: usize,
) -> Result<DocumentoPreparado, ErroAssinatura> {
    preparar_em(pdf, nome, reserva, &Local::now())
}

pub fn preparar_em<Tz: TimeZone>(
    pdf: &[u8],
    nome: &str,
    reserva: usize,
    agora: &DateTime<Tz>,
) -> Result<DocumentoPreparado, ErroAssinatura> {
    preparar_interno(pdf, nome, reserva, agora).map_err(invalido)
}

fn preparar_interno<Tz: TimeZone>(
    pdf: &[u8],
    nome: &str,
    reserva: usize,
    agora: &DateTime<Tz>,
) -> R<DocumentoPreparado> {
    let documento = abrir(pdf)?;
    let id_raiz = id_raiz(&documento)?;
    let raiz_original = raiz(&documento)?;
    let lista_paginas = paginas(&documento, raiz_original)?;
    let primeira = *lista_paginas.first().ok_or("documento sem páginas")?;
    let posicao = calcular_posicao(nome, &campos_assinados(&documento, raiz_original)?);
    let mut escritor = Escritor::novo(pdf, &documento)?;
    let mut alteracoes = Alteracoes {
        documento: &documento,
        objetos: BTreeMap::new(),
    };

    // Primeira revisão: o widget, nas anotações de todas as páginas e em /Fields.
    let id_widget = escritor.novo_id();
    let mut widget = Dictionary::from_iter([
        ("FT", Object::Name(b"Sig".to_vec())),
        ("Type", Object::Name(b"Annot".to_vec())),
        ("Subtype", Object::Name(b"Widget".to_vec())),
        ("F", Object::Integer(FLAG_IMPRIMIR)),
        (
            "DA",
            Object::String(b"/Helv 0 Tf 0 g".to_vec(), StringFormat::Literal),
        ),
        ("T", string_texto(&posicao.nome_campo)),
        ("P", Object::Reference(primeira)),
        (
            "Rect",
            Object::Array(vec![
                numero(posicao.x1),
                numero(posicao.y1),
                numero(posicao.x2),
                numero(posicao.y2),
            ]),
        ),
    ]);
    alteracoes
        .objetos
        .insert(id_widget, Object::Dictionary(widget.clone()));
    for &id_pagina in &lista_paginas {
        let mut pagina = alteracoes.atual_dicionario(id_pagina)?;
        if alteracoes.anexar(&mut pagina, b"Annots", id_widget)? {
            alteracoes
                .objetos
                .insert(id_pagina, Object::Dictionary(pagina));
        }
    }
    // A referência aparece uma única vez em /Fields, mesmo com o widget em várias páginas.
    let mut raiz_atual = alteracoes.atual_dicionario(id_raiz)?;
    let local_form = match raiz_atual.get(b"AcroForm").ok().cloned() {
        None => {
            let id_form = escritor.novo_id();
            let mut form = Dictionary::from_iter([("Fields", Object::Array(Vec::new()))]);
            alteracoes.anexar(&mut form, b"Fields", id_widget)?;
            alteracoes.objetos.insert(id_form, Object::Dictionary(form));
            raiz_atual.set("AcroForm", Object::Reference(id_form));
            alteracoes
                .objetos
                .insert(id_raiz, Object::Dictionary(raiz_atual.clone()));
            LocalForm::Indireto(id_form)
        }
        Some(Object::Reference(id_form)) => {
            let mut form = alteracoes.atual_dicionario(id_form)?;
            alteracoes.anexar(&mut form, b"Fields", id_widget)?;
            alteracoes.objetos.insert(id_form, Object::Dictionary(form));
            LocalForm::Indireto(id_form)
        }
        Some(Object::Dictionary(mut form)) => {
            alteracoes.anexar(&mut form, b"Fields", id_widget)?;
            raiz_atual.set("AcroForm", Object::Dictionary(form));
            alteracoes
                .objetos
                .insert(id_raiz, Object::Dictionary(raiz_atual.clone()));
            LocalForm::NaRaiz
        }
        Some(_) => return Err("/AcroForm inválido".into()),
    };
    let form_rev1 = match local_form {
        LocalForm::Indireto(id) => Some((id, alteracoes.atual_dicionario(id)?)),
        LocalForm::NaRaiz => None,
    };
    alteracoes.gravar(&mut escritor);

    // Segunda revisão: o dicionário da assinatura, a aparência e o /SigFlags.
    let id_assinatura = escritor.novo_id();
    let id_aparencia = escritor.novo_id();
    widget.set("F", Object::Integer(FLAG_IMPRIMIR_BLOQUEADO));
    widget.set("V", Object::Reference(id_assinatura));
    widget.set(
        "AP",
        Object::Dictionary(Dictionary::from_iter([(
            "N",
            Object::Reference(id_aparencia),
        )])),
    );
    let mut corpos = BTreeMap::new();
    corpos.insert(id_widget, em_bytes(&Object::Dictionary(widget)));
    corpos.insert(id_aparencia, em_bytes(&aparencia(&posicao, nome)));
    match form_rev1 {
        Some((id_form, mut form)) => {
            form.set("SigFlags", Object::Integer(3));
            corpos.insert(id_form, em_bytes(&Object::Dictionary(form)));
        }
        None => {
            let Ok(Object::Dictionary(form)) = raiz_atual.get_mut(b"AcroForm") else {
                return Err("/AcroForm inválido".into());
            };
            form.set("SigFlags", Object::Integer(3));
            corpos.insert(id_raiz, em_bytes(&Object::Dictionary(raiz_atual)));
        }
    }
    let capacidade_hex = reserva * 2;
    let mut assinatura =
        b"<</Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /M ".to_vec();
    escrita::string_literal(data_pdf(agora).as_bytes(), &mut assinatura);
    assinatura.extend_from_slice(b" /Reason () /Location () /ContactInfo () /ByteRange ");
    let posicao_byte_range = assinatura.len();
    assinatura.extend_from_slice(MODELO_BYTE_RANGE);
    assinatura.extend_from_slice(b" /Contents <");
    let posicao_contents = assinatura.len() - 1;
    assinatura.extend(std::iter::repeat_n(b'0', capacidade_hex));
    assinatura.extend_from_slice(b">>>");
    corpos.insert(id_assinatura, assinatura);
    let posicoes = escritor.gravar_revisao(&corpos);

    let corpo = posicoes[&id_assinatura];
    let mut dados = escritor.saida;
    let a = corpo + posicao_contents;
    let b = a + capacidade_hex + 2;
    let c = dados.len() - b;
    let mut faixa = format!("[0 {a} {b} {c}]").into_bytes();
    if faixa.len() > MODELO_BYTE_RANGE.len() {
        return Err("documento grande demais".into());
    }
    faixa.resize(MODELO_BYTE_RANGE.len(), b' ');
    let inicio_faixa = corpo + posicao_byte_range;
    dados[inicio_faixa..inicio_faixa + faixa.len()].copy_from_slice(&faixa);

    let mut hash = Sha256::new();
    hash.update(&dados[..a]);
    hash.update(&dados[b..]);
    Ok(DocumentoPreparado {
        digest: hash.finalize().into(),
        posicao,
        dados,
        inicio_hex: a + 1,
        capacidade_hex,
    })
}
