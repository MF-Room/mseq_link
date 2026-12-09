# mseq_link_protocol

The protocol between [mseq_link](https://crates.io/crates/mseq_link), on the PC, and its server,
which mseq_link loads into the MSeq board's RAM: the messages, their frames on the serial link, and
what the server does with each.

To program the board, use [mseq_link](https://crates.io/crates/mseq_link): it carries the server
already built, and speaks this protocol for you. This crate is for that server, and for mseq_link
itself.

Licensed under the GNU Lesser General Public License, version 2.1 only (`LGPL-2.1-only`).
