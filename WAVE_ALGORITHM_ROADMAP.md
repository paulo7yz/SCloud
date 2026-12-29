# Wave Algorithm Roadmap — SCloud

Guia prático com o que já está implementado no **Wave** (`src/wave.rs` + `src/app.rs`), o que times de recomendação musical (Spotify, YouTube Music/Google Research, engenharia de recommender systems e comunidades como `r/soundcloud`) recomendam, e o que vale implementar nos próximos ciclos em Rust local (sem servidor externo).

---

## 1. O que o Wave já tem hoje (commit `7962674`)

- [x] **Ranking aprendido online (SGD)** em `~/.config/scloud/wave_model.json` alimentado por skips, likes, replays e fim de faixa
- [x] **Exploração controlada via Bandit UCB1** por fonte (`related`, `feat`, `uploader`, `query`)
- [x] **Embeddings locais esparsos** (artista, gênero, tokens do título, tags de versão) com similaridade cosseno
- [x] **Bayesian smoothing** em `engagement_bonus`: `(likes + 2) / (plays + 80)`
- [x] **MMR (Maximal Marginal Relevance)** penalizando repetição de artista, uploader e gênero no mesmo lote
- [x] **Recência suave** (permite replay ocasional em vez de excluir 25–60 faixas na marra)
- [x] **Canonical key estrita + near-duplicate** (deduplica reposts preservando `remix`, `live`, `slowed`, `reverb`, `instrumental`, etc.)
- [x] **Cache TTL (10 min, teto 128) + concorrência limitada (máx. 4 workers)**
- [x] **Skip graduado por tempo ouvido** (`< 8 s` forte, `8–25 s` leve, `25–60%` neutro, `>= 80%` positivo) com proteção para artistas que você curte (`>= 2` likes)
- [x] **Cooldown por faixa** (1–12 dias) sem queimar o catálogo do artista
- [x] **Skip streak ao vivo** (2 skips seguidos renovam a fila evitando o gênero/artista pulado)
- [x] **Perfil por horário do dia** (`day` 06h–18h vs. `night` 19h–05h)
- [x] **Transições `A → B`** entre gêneros/artistas que fluem sem skip
- [x] **Detector de "vício"** (seek pra trás `>= 10 s` e `Repeat::One`)
- [x] **Filtro anti-lixo do SoundCloud** (`live at`, `snippet`, `leak`, `concert`, `full album`, `teaser`, `preview`, `fancam`, etc.)
- [x] **Âncora de co-ocorrência de playlists** (`lib.playlists`)
- [x] **Refresh suave após >= 2 h parado**
- [x] **Telemetria A/B** (`A` = baseline fixo, `B` = aprendido + MMR)

---

## 2. O que os devs e pesquisas recomendam (Fontes)

### A. Sinais comportamentais importam mais que "cliques"
- Segundo guias de engenharia e análises do algoritmo do Spotify ([MusicPulse](https://www.musicpulse.app/blog/save-rate-skip-rate-stream-through-the-3-metrics-that-run-your-career), [Music Tomorrow](https://music-tomorrow.com/blog/how-spotify-recommendation-system-works-complete-guide), [Dynamoi](https://dynamoi.com/learn/spotify-algorithm)), as 3 métricas que realmente preveem satisfação são:
  - **Save / Like Rate** (intenção de longo prazo)
  - **Skip Rate nos primeiros 30 s** (principal penalidade; acima de ~50% em descoberta derruba o alcance)
  - **Stream-Through Rate (`>= 90%`)** (muito mais confiável que save isolado, porque a música precisou segurar atenção até o fim)
- A estrela-guia (north star) citada no trabalho de RL do Spotify ([Spotify Research](https://research.atspotify.com/2024/05/in-context-exploration-exploitation-for-reinforcement-learning)) é **duração da sessão** (*session extension*): uma faixa boa é a que faz a pessoa **continuar ouvindo**.

### B. Sequência e contexto de sessão (em vez de gosto estático)
- O time do **YouTube Music / Google Research** ([Transformers in Music Recommendation](https://research.google/blog/transformers-in-music-recommendation/)) destaca que o gosto muda **dentro da mesma sessão** (ex.: academia vs. trabalho vs. madrugada).
- Os sinais sequenciais que mais pesam no ranking deles:
  - **Intenção da ação**: clique manual vs. autoplay vs. interrupção (skip)
  - **Saliência**: *porcentagem* da faixa ouvida + *tempo desde a última ação*
  - **Contexto imediato**: não basta saber *o que* você curte, mas *o que acabou de tocar*
- **Modelos de sessão** (ex.: *Item2Vec*, onde cada sessão é uma "frase" e cada música é uma "palavra") capturam relações que `related_tracks` sozinho não encontra ([Session-Based RecSys](https://medium.com/@omerhalidcinar/session-based-recommender-systems-with-recurrent-neural-networks-4c756dbdd7c9)).

### C. Normalização, filtragem híbrida e evitar "bolha"
- Um erro comum apontado por devs de recommender systems ([LOW/CODE](https://www.lowcode.agency/blog/how-to-build-an-ai-music-recommendation-engine-for-your-platform)) é **não normalizar features** antes de calcular similaridade (features com escala grande engolem as demais).
- **Solução recomendada**: começar híbrido (conteúdo + sinais implícitos) e combinar **exploração vs. exploração** para não cair em bolha de filtro (*filter bubble*).
- Em discussões do `r/soundcloud` ([r/soundcloud](https://www.reddit.com/r/soundcloud/comments/1m865zc/how_satisfied_are_you_with_soundclouds_music/)), usuários reclamam que o algoritmo oficial se prende demais ao scroll/histórico imediato e sofre com busca/metadados inconsistentes — ou seja, **qualidade de metadados + deduplicação + controle local de sessão** são o maior diferencial de um cliente como o SCloud.

---

## 3. Próximos passos recomendados pro SCloud (sem servidor)

Priorizado por **impacto / esforço**:

### Prioridade Alta
1. **Separar "skip por intro lenta" vs. "skip de música ruim"**
   - Músicas de eletrônico/ambient/phonk têm intro mais longa; usar o **gênero** para ajustar o limite do skip (`< 8 s` em trap/pop vs. `< 15 s` em house/ambient).
2. **Sinal explícito de intenção (manual vs. autoplay)**
   - Quando você **clica** numa música da busca/artista, dê peso muito maior ao embedding/seed da sessão do que quando ela veio só por autoplay.
3. **Decaimento temporal (multi-timescale taste)**
   - Manter **2 vetores de gosto**: um *curto prazo* (últimos 3 dias) e um *longo prazo* (últimos 90 dias), misturados por `WaveKind` (`Day` puxa mais curto prazo, `Taste` puxa mais longo prazo).
4. **Exibir `wave::ab_summary()` numa aba/tooltip discreta**
   - Assim dá pra enxergar em números se a variante `B` (aprendido + MMR) está realmente vencendo a `A` (baseline) no seu uso real.

### Prioridade Média
5. **Item2Vec leve local (co-ocorrência em sessões e playlists)**
   - Mesmo sem Python/PyTorch, dá pra construir um grafo de co-ocorrência de artistas/faixas a partir das suas sessões e playlists (PPMI + cosseno), achando artistas "ponte" entre gêneros que você curte.
6. **Análise de waveform (energia / intro / silêncio) — já disponível via `waveform_url`!**
   - O SoundCloud já devolve `~1800` pontos de amplitude no `waveform`! Dá pra estimar localmente (em 1 ms):
     - **energia média** (RMS) → separa automaticamente `Calm` vs. `Energetic` mesmo sem tag de gênero!
     - **tempo de entrada** (quanto tempo até passar de `X%` da energia) → melhora detecção de intro longa / lixo com silêncio.
     - **faixa dinâmica / clipe** → ajuda a filtrar upload abafado/estourado.
7. **Normalização por feature (z-score / rank-percentile)** antes do MMR
   - Evita que um score com escala maior domine `lambda * relevance - (1 - lambda) * sim`.
8. **Calibrar temperatura do bandit por modo**
   - Menos exploração no `Favorite`/`Radio` (você quer coesão) e mais exploração no `Discover` (você quer novidade).

### Prioridade Baixa (nice-to-have)
9. **Detecção de idioma por título/descrição** para não misturar faixas de idiomas aleatórios quando não combinam com a sessão.
10. **Exportar/importar `wave_model.json`** junto com as configurações/backups do SCloud.

---

## 4. Benchmarks de referência pra validar no A/B

Referência de mercado por gênero ([MusicPulse](https://www.musicpulse.app/blog/save-rate-skip-rate-stream-through-the-3-metrics-that-run-your-career)):

| Gênero | Skip Rate médio (`< 30 s`) | Stream-Through médio (`>= 90%`) |
| --- | --- | --- |
| Hip-Hop / Rap | 35%–45% | 42%–50% |
| Pop | 30%–40% | 48%–55% |
| Indie Rock | 32%–38% | 50%–58% |
| Electronic / Dance | 28%–35% | 55%–65% |
| R&B / Soul | 28%–35% | 52%–60% |
| Ambient / Classical | 20%–28% | 65%–78% |

**Meta prática pro Wave (variante `B` vs. `A`)**:
- `skip_rate` **menor** que `A` (idealmente abaixo de `30%` no uso geral)
- `avg_listen_sec` **maior** que `A` (sessão mais longa = menos trocas)
- `like_rate` **maior ou igual** ao de `A`
