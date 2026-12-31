"""生成 BIFF 数值格式的跨实现差分，输入按浮点位模式保存。"""
from docvortex.analyzers.native.office.xls import number_format as fmt
from pathlib import Path
import json, random,struct


def main():
    """覆盖内建格式、区域货币、条件、转义、日期纪元和精度边界。"""
    codes=list(fmt.BUILTIN_NUMBER_FORMATS.values())+[None,'General','0.00;(0.00)',r'0.0\ "m/s"','"~"General" kg"','0.00_);(0.00)','0.0,,','# ?/8','??/??','0.0%','"$"#,##0.00','[<=0]0.00;[>50]0.0;"bad"','[Color1]0.0;-0;"-";"表示 "@','[$¥-804]#,##0.00','0.0000000000','0%','[h]','[mm]','[ss]','dd/mm/yyyy hh:mm:ss','0.00E-00','""','* 0','[','0;0;0;0;0','0.00##??','0.0#%','0.##","','????.?#','#.0','0.000e+000']
    rng=random.Random(1162)
    numbers=[0.,-0.,1.,-1.,59.,60.,61.,0.5,0.1,0.2,0.3,0.995,2.675,999.9999,-3.5,1234.5,12345.,5.25,12345678.,0.075,3.51,1.5,46096.,46024.,1e-6,1e-5,1e-4,1e14,1e15,-1e16,0.999999999999,1.125,2.99999999]
    numbers+=[rng.uniform(-1,1)*10**rng.randint(-7,12) for _ in range(416)]
    values=[]
    for index,code in enumerate(codes):
        for i,n in enumerate(numbers):
            mac=bool(i%2)
            values.append([index,struct.pack('>d',n).hex(),mac,fmt.format_number(n,code,date1904=mac)])
    out=dict(codes=codes,values=values,text=[fmt.format_text('hi',c) for c in codes])
    Path('output/native/xls-numbers.json').write_text(json.dumps(out,ensure_ascii=False))
    print(len(values),len(codes))


if __name__=='__main__':
    main()
