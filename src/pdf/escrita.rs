//! Serialização de objetos e gravação de atualizações incrementais.

use std::collections::BTreeMap;

use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat};

/// Grava `objeto` na sintaxe do PDF.
pub fn serializar(objeto: &Object, saida: &mut Vec<u8>) {
    match objeto {
        Object::Null => saida.extend_from_slice(b"null"),
        Object::Boolean(valor) => saida.extend_from_slice(if *valor { b"true" } else { b"false" }),
        Object::Integer(valor) => saida.extend_from_slice(valor.to_string().as_bytes()),
        Object::Real(valor) => {
            let texto = if valor.is_finite() {
                valor.to_string()
            } else {
                "0".into()
            };
            saida.extend_from_slice(texto.as_bytes());
        }
        Object::Name(nome) => nome_pdf(nome, saida),
        Object::String(bytes, StringFormat::Hexadecimal) => {
            saida.push(b'<');
            for b in bytes {
                saida.extend_from_slice(format!("{b:02x}").as_bytes());
            }
            saida.push(b'>');
        }
        Object::String(bytes, StringFormat::Literal) => string_literal(bytes, saida),
        Object::Array(itens) => {
            saida.push(b'[');
            for (i, item) in itens.iter().enumerate() {
                if i > 0 {
                    saida.push(b' ');
                }
                serializar(item, saida);
            }
            saida.push(b']');
        }
        Object::Dictionary(dicionario) => serializar_dicionario(dicionario, saida),
        Object::Stream(fluxo) => {
            let mut dicionario = fluxo.dict.clone();
            dicionario.set("Length", Object::Integer(fluxo.content.len() as i64));
            serializar_dicionario(&dicionario, saida);
            saida.extend_from_slice(b"\nstream\n");
            saida.extend_from_slice(&fluxo.content);
            saida.extend_from_slice(b"\nendstream");
        }
        Object::Reference((numero, geracao)) => {
            saida.extend_from_slice(format!("{numero} {geracao} R").as_bytes());
        }
    }
}

pub fn serializar_dicionario(dicionario: &Dictionary, saida: &mut Vec<u8>) {
    saida.extend_from_slice(b"<<");
    for (chave, valor) in dicionario.iter() {
        nome_pdf(chave, saida);
        saida.push(b' ');
        serializar(valor, saida);
    }
    saida.extend_from_slice(b">>");
}

fn nome_pdf(nome: &[u8], saida: &mut Vec<u8>) {
    saida.push(b'/');
    for &b in nome {
        if !(0x21..=0x7e).contains(&b) || b"#()<>[]{}/%".contains(&b) {
            saida.extend_from_slice(format!("#{b:02X}").as_bytes());
        } else {
            saida.push(b);
        }
    }
}

pub fn string_literal(bytes: &[u8], saida: &mut Vec<u8>) {
    saida.push(b'(');
    for &b in bytes {
        match b {
            b'\\' | b'(' | b')' => saida.extend_from_slice(&[b'\\', b]),
            // Um CR literal seria lido como LF.
            b'\r' => saida.extend_from_slice(b"\\r"),
            _ => saida.push(b),
        }
    }
    saida.push(b')');
}

pub fn em_bytes(objeto: &Object) -> Vec<u8> {
    let mut saida = Vec::new();
    serializar(objeto, &mut saida);
    saida
}

/// Acrescenta revisões a um PDF existente, preservando os bytes originais.
pub struct Escritor {
    pub saida: Vec<u8>,
    /// Posição da seção de referência cruzada mais recente.
    anterior: usize,
    /// Mantém o formato do original: tabela clássica ou stream de referência cruzada.
    xref_em_stream: bool,
    proximo_numero: u32,
    trailer_base: Dictionary,
}

impl Escritor {
    pub fn novo(original: &[u8], documento: &Document) -> Result<Self, String> {
        let inicio = documento.xref_start;
        let em_stream = !original
            .get(inicio..)
            .is_some_and(|resto| resto.starts_with(b"xref"));
        let tamanho = documento
            .trailer
            .get(b"Size")
            .and_then(Object::as_i64)
            .ok()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);
        let mut trailer_base = Dictionary::new();
        for chave in [&b"Root"[..], b"Info", b"ID"] {
            if let Ok(valor) = documento.trailer.get(chave) {
                trailer_base.set(chave, valor.clone());
            }
        }
        if !trailer_base.has(b"Root") {
            return Err("trailer sem /Root".into());
        }
        Ok(Self {
            saida: original.to_vec(),
            anterior: inicio,
            xref_em_stream: em_stream,
            proximo_numero: tamanho.max(documento.max_id + 1),
            trailer_base,
        })
    }

    pub fn novo_id(&mut self) -> ObjectId {
        let id = (self.proximo_numero, 0);
        self.proximo_numero += 1;
        id
    }

    /// Grava os objetos e uma nova seção de referência cruzada. Devolve a posição do corpo de
    /// cada objeto, logo depois de `N G obj\n`.
    pub fn gravar_revisao(
        &mut self,
        objetos: &BTreeMap<ObjectId, Vec<u8>>,
    ) -> BTreeMap<ObjectId, usize> {
        if !self.saida.ends_with(b"\n") && !self.saida.ends_with(b"\r") {
            self.saida.push(b'\n');
        }
        let mut posicoes = BTreeMap::new();
        let mut entradas = BTreeMap::new();
        for (&(numero, geracao), corpo) in objetos {
            entradas.insert((numero, geracao), self.saida.len());
            self.saida
                .extend_from_slice(format!("{numero} {geracao} obj\n").as_bytes());
            posicoes.insert((numero, geracao), self.saida.len());
            self.saida.extend_from_slice(corpo);
            self.saida.extend_from_slice(b"\nendobj\n");
        }
        let mut trailer = self.trailer_base.clone();
        trailer.set("Prev", Object::Integer(self.anterior as i64));
        let inicio = self.saida.len();
        if self.xref_em_stream {
            let id = self.novo_id();
            entradas.insert(id, inicio);
            trailer.set("Size", Object::Integer(self.proximo_numero as i64));
            self.gravar_xref_stream(id, &entradas, trailer);
        } else {
            trailer.set("Size", Object::Integer(self.proximo_numero as i64));
            self.gravar_tabela(&entradas, &trailer);
        }
        self.saida
            .extend_from_slice(format!("startxref\n{inicio}\n%%EOF\n").as_bytes());
        self.anterior = inicio;
        posicoes
    }

    fn gravar_tabela(&mut self, entradas: &BTreeMap<ObjectId, usize>, trailer: &Dictionary) {
        self.saida.extend_from_slice(b"xref\n");
        for grupo in agrupar(entradas) {
            let primeiro = grupo[0].0.0;
            self.saida
                .extend_from_slice(format!("{primeiro} {}\n", grupo.len()).as_bytes());
            for ((_, geracao), posicao) in grupo {
                self.saida
                    .extend_from_slice(format!("{posicao:010} {geracao:05} n \n").as_bytes());
            }
        }
        self.saida.extend_from_slice(b"trailer\n");
        serializar_dicionario(trailer, &mut self.saida);
        self.saida.push(b'\n');
    }

    fn gravar_xref_stream(
        &mut self,
        id: ObjectId,
        entradas: &BTreeMap<ObjectId, usize>,
        mut dicionario: Dictionary,
    ) {
        let mut indice = Vec::new();
        let mut dados = Vec::new();
        for grupo in agrupar(entradas) {
            indice.push(Object::Integer(grupo[0].0.0 as i64));
            indice.push(Object::Integer(grupo.len() as i64));
            for ((_, geracao), posicao) in grupo {
                dados.push(1);
                dados.extend_from_slice(&(posicao as u32).to_be_bytes());
                dados.extend_from_slice(&geracao.to_be_bytes());
            }
        }
        dicionario.set("Type", Object::Name(b"XRef".to_vec()));
        dicionario.set("Index", Object::Array(indice));
        dicionario.set(
            "W",
            Object::Array(vec![
                Object::Integer(1),
                Object::Integer(4),
                Object::Integer(2),
            ]),
        );
        let fluxo = Object::Stream(lopdf::Stream::new(dicionario, dados));
        self.saida
            .extend_from_slice(format!("{} {} obj\n", id.0, id.1).as_bytes());
        serializar(&fluxo, &mut self.saida);
        self.saida.extend_from_slice(b"\nendobj\n");
    }
}

/// Entradas em grupos de números consecutivos, como pedem as subseções da referência cruzada.
fn agrupar(entradas: &BTreeMap<ObjectId, usize>) -> Vec<Vec<(ObjectId, usize)>> {
    let mut grupos: Vec<Vec<(ObjectId, usize)>> = Vec::new();
    for (&id, &posicao) in entradas {
        match grupos.last_mut() {
            Some(grupo) if grupo.last().is_some_and(|(ultimo, _)| ultimo.0 + 1 == id.0) => {
                grupo.push((id, posicao));
            }
            _ => grupos.push(vec![(id, posicao)]),
        }
    }
    grupos
}
