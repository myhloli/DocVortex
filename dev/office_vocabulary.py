"""从固定的 v0.11.2 数据表和 pylatexenc 2.12 生成 MTEF、OMML 符号词汇，无执行逻辑。"""
from pathlib import Path
import json
from docvortex.analyzers.native.office.equation import mtef as m,mtef_v5 as v,latex_dict as d,omml
from pylatexenc.latexencode import get_builtin_uni2latex_dict

dst=Path(__file__).resolve().parents[1]/'resources/office'


def save(name,data):
    """按稳定顺序存放，保留每个符号的空格和命令边界。"""
    path=dst/(name+'.json')
    path.write_text(json.dumps(data,sort_keys=True,ensure_ascii=False,indent=1)+'\n')
    print(name,path.stat().st_size)


def main():
    """导出原字符集及编码器中明确映射的符号，未知字符在解码端按原文保留。"""
    save('mtef',dict(chars=m._CHAR_LATEX,symbol=v._SYMBOL_FONT_POSITION_TO_UNICODE,extra=v._MTEXTRA_FONT_POSITION_TO_UNICODE,pua=v._MTCODE_PUA_TO_LATEX))
    from docvortex.foundation import _symbol_fonts as symbols
    from mammoth.docx.dingbats import dingbats
    office={name:{s:ch for s in range(256)if (ch:=symbols.decode_office_symbol(name,s))}for name in ('symbol','mtextra','wingdings','wingdings2','wingdings3','webdings')}
    office['mammoth']={f'{font}/{code}':chr(value)for (font,code),value in dingbats.items()}
    save('symbol-fonts',office)
    encoder=omml.oMath2Latex.__new__(omml.oMath2Latex)
    codes=set(chr(i)for i in get_builtin_uni2latex_dict())|set(d.T)|set(d.CHARS)
    codes.update(chr(i)for i in range(128))
    save('omml',dict(symbols={s:mapped for s in codes if (mapped:=encoder.process_unicode(s))!=s},accents=d.CHR,operators=d.CHR_BO,delimiters=d.T,functions=d.FUNC,limits=d.LIM_FUNC))


if __name__=='__main__':
    main()
